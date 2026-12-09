//! Agent apps on this machine and whether abu is in their MCP settings. Only installed agents are listed;
//! adding abu writes the agent's own settings file (or runs its CLI), keeping everything else in it.

use serde_json::{Value, json};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Where an agent keeps its MCP servers, and in what shape.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Format {
    /// JSON: `{<servers>: {"abu": {"command", "args"}}}`, with an optional `"type": "stdio"`.
    Json { servers: &'static str, typed: bool },
    /// OpenCode's JSON: `{"mcp": {"abu": {"type": "local", "command": [abu, "mcp"], "enabled": true}}}`.
    OpenCode,
    /// Codex's TOML: `[mcp_servers.abu]` with `command` and `args`.
    CodexToml,
    /// Claude Code: its CLI writes ~/.claude.json, which running sessions rewrite too; read only here.
    ClaudeCli,
}

#[derive(Debug, PartialEq)]
pub struct Kind {
    pub key: &'static str,
    pub name: &'static str,
    /// Any of these on PATH, or `dir` existing, means it's installed.
    commands: &'static [&'static str],
    dir: &'static str,
    /// The settings file, under the home folder.
    file: &'static str,
    format: Format,
}

pub const KINDS: &[Kind] = &[
    Kind { key: "claude", name: "Claude Code", commands: &["claude"], dir: ".claude", file: ".claude.json", format: Format::ClaudeCli },
    Kind { key: "codex", name: "Codex", commands: &["codex"], dir: ".codex", file: ".codex/config.toml", format: Format::CodexToml },
    Kind { key: "gemini", name: "Gemini CLI", commands: &["gemini"], dir: ".gemini", file: ".gemini/settings.json", format: Format::Json { servers: "mcpServers", typed: false } },
    Kind { key: "cursor", name: "Cursor", commands: &["cursor", "cursor-agent"], dir: ".cursor", file: ".cursor/mcp.json", format: Format::Json { servers: "mcpServers", typed: false } },
    Kind { key: "opencode", name: "OpenCode", commands: &["opencode"], dir: ".config/opencode", file: ".config/opencode/opencode.json", format: Format::OpenCode },
    Kind { key: "windsurf", name: "Windsurf", commands: &["windsurf"], dir: ".codeium/windsurf", file: ".codeium/windsurf/mcp_config.json", format: Format::Json { servers: "mcpServers", typed: false } },
    Kind { key: "vscode", name: "VS Code", commands: &["code"], dir: ".config/Code/User", file: ".config/Code/User/mcp.json", format: Format::Json { servers: "servers", typed: true } },
];

pub fn kind(key: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| k.key == key)
}

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    NotAdded,
    Added,
    /// An `abu` entry that starts something else (an older install, another path).
    Elsewhere(String),
    /// The settings file can't be read or parsed (comments in JSON, say).
    Unreadable(String),
}

impl State {
    pub fn label(&self) -> &'static str {
        match self {
            State::NotAdded => "Not added",
            State::Added => "Added",
            State::Elsewhere(_) => "Update",
            State::Unreadable(_) => "Can't read",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Agent {
    pub kind: &'static Kind,
    pub file: PathBuf,
    pub state: State,
    /// The agent's CLI, when the change goes through it (Claude Code).
    cli: Option<PathBuf>,
}

impl Agent {
    pub fn name(&self) -> &'static str {
        self.kind.name
    }
}

/// The installed agents, each with abu's state in its settings. `me`: the abu binary their entry should start.
pub fn scan(home: &Path, path: &OsStr, me: &Path) -> Vec<Agent> {
    KINDS
        .iter()
        .filter_map(|k| {
            let cli = k.commands.iter().find_map(|c| crate::setup::on_path(c, path));
            if cli.is_none() && !home.join(k.dir).is_dir() {
                return None;
            }
            let file = home.join(k.file);
            Some(Agent { kind: k, state: state(k, &file, me, path), file, cli })
        })
        .collect()
}

/// The command an entry starts, if there's an `abu` entry.
fn entry_command(k: &Kind, file: &Path) -> Result<Option<String>, String> {
    let text = match fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    if k.format == Format::CodexToml {
        let v: toml::Table = toml::from_str(&text).map_err(|e| e.message().to_owned())?;
        let entry = v.get("mcp_servers").and_then(|s| s.get("abu"));
        return Ok(entry.map(|e| e.get("command").and_then(toml::Value::as_str).unwrap_or_default().to_owned()));
    }
    if text.trim().is_empty() {
        return Ok(None);
    }
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("not plain JSON ({e})"))?;
    let entry = match k.format {
        Format::Json { servers, .. } => v.get(servers).and_then(|s| s.get("abu")).cloned(),
        Format::OpenCode => v.pointer("/mcp/abu").map(|e| json!({"command": e["command"][0]})),
        Format::ClaudeCli => v.pointer("/mcpServers/abu").cloned(),
        Format::CodexToml => unreachable!(),
    };
    Ok(entry.map(|e| e["command"].as_str().unwrap_or_default().to_owned()))
}

fn state(k: &Kind, file: &Path, me: &Path, path: &OsStr) -> State {
    match entry_command(k, file) {
        Err(e) => State::Unreadable(e),
        Ok(None) => State::NotAdded,
        Ok(Some(c)) if starts_me(&c, me, path) => State::Added,
        Ok(Some(c)) => State::Elsewhere(c),
    }
}

/// Whether `command` starts this abu: the same path, or a bare name (`abu`) that PATH resolves to it.
fn starts_me(command: &str, me: &Path, path: &OsStr) -> bool {
    let found = if command.contains('/') { Some(PathBuf::from(command)) } else { crate::setup::on_path(command, path) };
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    found.is_some_and(|f| real(&f) == real(me))
}

/// Puts abu into the agent's MCP settings, starting `me` (replacing an `abu` entry that starts something else).
pub fn add(a: &Agent, me: &Path) -> Result<(), String> {
    let me_s = me.to_string_lossy().into_owned();
    match a.kind.format {
        Format::ClaudeCli => {
            let cli = a.cli.as_ref().ok_or("the claude command isn't on PATH")?;
            if a.state != State::NotAdded {
                run(cli, &["mcp", "remove", "--scope", "user", "abu"])?;
            }
            run(cli, &["mcp", "add", "--scope", "user", "abu", "--", &me_s, "mcp"])
        }
        Format::CodexToml => {
            let text = read(&a.file)?;
            let block = format!("[mcp_servers.abu]\ncommand = {}\nargs = [\"mcp\"]\n", toml::Value::String(me_s));
            let kept = without_table(&text, "mcp_servers.abu");
            let sep = if kept.is_empty() || kept.ends_with("\n\n") { "" } else if kept.ends_with('\n') { "\n" } else { "\n\n" };
            let out = format!("{kept}{sep}{block}");
            toml::from_str::<toml::Table>(&out).map_err(|e| format!("not changing {}: {}", a.file.display(), e.message()))?;
            write(&a.file, &out)
        }
        Format::Json { servers, typed } => edit_json(&a.file, |v| {
            let mut entry = json!({"command": me_s, "args": ["mcp"]});
            if typed {
                entry = json!({"type": "stdio", "command": me_s, "args": ["mcp"]});
            }
            object(v, servers)?.insert("abu".into(), entry);
            Ok(())
        }),
        Format::OpenCode => edit_json(&a.file, |v| {
            object(v, "mcp")?.insert("abu".into(), json!({"type": "local", "command": [me_s, "mcp"], "enabled": true}));
            Ok(())
        }),
    }
}

/// Takes abu out of the agent's MCP settings.
pub fn remove(a: &Agent) -> Result<(), String> {
    match a.kind.format {
        Format::ClaudeCli => run(a.cli.as_ref().ok_or("the claude command isn't on PATH")?, &["mcp", "remove", "--scope", "user", "abu"]),
        Format::CodexToml => {
            let text = read(&a.file)?;
            write(&a.file, &without_table(&text, "mcp_servers.abu"))
        }
        Format::Json { servers, .. } => edit_json(&a.file, |v| {
            object(v, servers)?.shift_remove("abu");
            Ok(())
        }),
        Format::OpenCode => edit_json(&a.file, |v| {
            object(v, "mcp")?.shift_remove("abu");
            Ok(())
        }),
    }
}

fn run(cli: &Path, args: &[&str]) -> Result<(), String> {
    let out = std::process::Command::new(cli)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("can't run {}: {e}", cli.display()))?;
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    Err(format!("{} {} failed: {}", cli.display(), args.join(" "), err.trim().lines().last().unwrap_or("no message")))
}

fn read(file: &Path) -> Result<String, String> {
    match fs::read_to_string(file) {
        Ok(t) => Ok(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("can't read {}: {e}", file.display())),
    }
}

/// Writes through a temporary file and a rename, keeping the file's permissions.
fn write(file: &Path, text: &str) -> Result<(), String> {
    let dir = file.parent().ok_or("no folder")?;
    fs::create_dir_all(dir).map_err(|e| format!("can't make {}: {e}", dir.display()))?;
    let tmp = file.with_extension("abu-tmp");
    let mode = fs::metadata(file).map(|m| m.permissions().mode()).ok();
    let done = fs::write(&tmp, text)
        .and_then(|()| mode.map_or(Ok(()), |m| fs::set_permissions(&tmp, fs::Permissions::from_mode(m))))
        .and_then(|()| fs::rename(&tmp, file));
    done.map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("can't write {}: {e}", file.display())
    })
}

fn edit_json(file: &Path, change: impl FnOnce(&mut Value) -> Result<(), String>) -> Result<(), String> {
    let text = read(file)?;
    let mut v: Value = if text.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(&text).map_err(|e| format!("{} isn't plain JSON ({e}), so abu won't rewrite it: add the entry by hand", file.display()))?
    };
    change(&mut v)?;
    write(file, &(serde_json::to_string_pretty(&v).unwrap() + "\n"))
}

/// `v[key]` as an object, made if missing.
fn object<'a>(v: &'a mut Value, key: &str) -> Result<&'a mut serde_json::Map<String, Value>, String> {
    let root = v.as_object_mut().ok_or("the settings file isn't a JSON object")?;
    root.entry(key).or_insert_with(|| json!({})).as_object_mut().ok_or_else(|| format!("\"{key}\" in the settings file isn't an object"))
}

/// The TOML text without the table `[name]` (its header up to the next header).
fn without_table(text: &str, name: &str) -> String {
    let header = |l: &str| l.trim_start().starts_with('[');
    let mut out = vec![];
    let mut skipping = false;
    for l in text.lines() {
        if header(l) {
            skipping = l.trim().trim_start_matches('[').trim_end_matches(']').trim() == name;
        }
        if !skipping {
            out.push(l);
        }
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    if out.is_empty() { String::new() } else { out.join("\n") + "\n" }
}

/// The settings entry for an agent abu doesn't edit itself, to paste by hand.
pub fn snippet(a: &Agent, me: &Path) -> String {
    let me = me.to_string_lossy();
    match a.kind.format {
        Format::ClaudeCli => format!("claude mcp add --scope user abu -- {me} mcp"),
        Format::CodexToml => format!("[mcp_servers.abu]\ncommand = \"{me}\"\nargs = [\"mcp\"]"),
        Format::Json { servers, typed } => {
            let mut e = json!({"command": me, "args": ["mcp"]});
            if typed {
                e = json!({"type": "stdio", "command": me, "args": ["mcp"]});
            }
            serde_json::to_string_pretty(&json!({servers: {"abu": e}})).unwrap()
        }
        Format::OpenCode => serde_json::to_string_pretty(&json!({"mcp": {"abu": {"type": "local", "command": [me, "mcp"], "enabled": true}}})).unwrap(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("abu-agents-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn only_installed_agents_are_listed() {
        let home = tmp("scan");
        let me = Path::new("/opt/abu");
        assert!(scan(&home, OsStr::new(""), me).is_empty());
        fs::create_dir_all(home.join(".codex")).unwrap();
        fs::create_dir_all(home.join(".config/opencode")).unwrap();
        let found: Vec<_> = scan(&home, OsStr::new(""), me).iter().map(|a| (a.kind.key, a.state.clone())).collect();
        assert_eq!(found, vec![("codex", State::NotAdded), ("opencode", State::NotAdded)]);
    }

    #[test]
    fn json_agents_keep_the_rest_of_their_settings() {
        let home = tmp("json");
        let me = Path::new("/opt/abu");
        fs::create_dir_all(home.join(".gemini")).unwrap();
        let file = home.join(".gemini/settings.json");
        fs::write(&file, r#"{"theme": "dark", "mcpServers": {"other": {"command": "x"}}, "zz": 1}"#).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        let a = &scan(&home, OsStr::new(""), me)[0];
        add(a, me).unwrap();
        let v: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(v["theme"], "dark");
        assert_eq!(v["mcpServers"]["other"]["command"], "x");
        assert_eq!(v["mcpServers"]["abu"], json!({"command": "/opt/abu", "args": ["mcp"]}));
        assert_eq!(v.as_object().unwrap().keys().collect::<Vec<_>>(), ["theme", "mcpServers", "zz"]);
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(state(a.kind, &file, me, OsStr::new("")), State::Added);
        assert_eq!(state(a.kind, &file, Path::new("/elsewhere/abu"), OsStr::new("")), State::Elsewhere("/opt/abu".into()));
        remove(a).unwrap();
        assert_eq!(state(a.kind, &file, me, OsStr::new("")), State::NotAdded);
        // A file with comments isn't rewritten.
        fs::write(&file, "// mine\n{}").unwrap();
        assert!(matches!(state(a.kind, &file, me, OsStr::new("")), State::Unreadable(_)));
        assert!(add(a, me).unwrap_err().contains("by hand"));
        assert_eq!(fs::read_to_string(&file).unwrap(), "// mine\n{}");
    }

    #[test]
    fn a_bare_name_that_path_finds_counts_as_added() {
        let home = tmp("bare");
        let bin = home.join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(home.join(".gemini")).unwrap();
        fs::write(bin.join("abu"), "").unwrap();
        fs::set_permissions(bin.join("abu"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(home.join(".gemini/settings.json"), r#"{"mcpServers": {"abu": {"command": "abu", "args": ["mcp"]}}}"#).unwrap();
        assert_eq!(scan(&home, bin.as_os_str(), &bin.join("abu"))[0].state, State::Added);
        assert_eq!(scan(&home, OsStr::new(""), &bin.join("abu"))[0].state, State::Elsewhere("abu".into()));
    }

    #[test]
    fn codex_toml_and_opencode() {
        let home = tmp("toml");
        let me = Path::new("/opt/abu");
        fs::create_dir_all(home.join(".codex")).unwrap();
        fs::create_dir_all(home.join(".config/opencode")).unwrap();
        let toml_file = home.join(".codex/config.toml");
        fs::write(&toml_file, "# mine\nmodel = \"x\"\n\n[mcp_servers.abu]\ncommand = \"/old/abu\"\nargs = [\"mcp\"]\n\n[profiles.a]\nk = 1\n").unwrap();
        let agents = scan(&home, OsStr::new(""), me);
        assert_eq!(agents[0].state, State::Elsewhere("/old/abu".into()));
        add(&agents[0], me).unwrap();
        let text = fs::read_to_string(&toml_file).unwrap();
        assert_eq!(text, "# mine\nmodel = \"x\"\n\n[profiles.a]\nk = 1\n\n[mcp_servers.abu]\ncommand = \"/opt/abu\"\nargs = [\"mcp\"]\n");
        assert_eq!(state(agents[0].kind, &toml_file, me, OsStr::new("")), State::Added);
        remove(&agents[0]).unwrap();
        assert_eq!(fs::read_to_string(&toml_file).unwrap(), "# mine\nmodel = \"x\"\n\n[profiles.a]\nk = 1\n");

        add(&agents[1], me).unwrap();
        let v: Value = serde_json::from_str(&fs::read_to_string(home.join(".config/opencode/opencode.json")).unwrap()).unwrap();
        assert_eq!(v["mcp"]["abu"], json!({"type": "local", "command": ["/opt/abu", "mcp"], "enabled": true}));
        assert_eq!(state(agents[1].kind, &home.join(".config/opencode/opencode.json"), me, OsStr::new("")), State::Added);
    }
}
