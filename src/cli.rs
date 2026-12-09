//! The one-shot command line: each command is one request to the host.

use crate::client::{CallError, Conn, Target, connections};
use crate::setup;
use base64::Engine;
use clap::{Args, Subcommand, ValueEnum};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Args, Clone)]
pub struct Opts {
    /// Browser to use (brave, chrome, ...)
    #[arg(short, long, global = true)]
    pub browser: Option<String>,
    /// Profile: folder, name or email
    #[arg(short, long, global = true)]
    pub profile: Option<String>,
    /// Exact connection key (see `abu ls`)
    #[arg(long, global = true)]
    pub key: Option<String>,
    /// Session that holds tabs (default: cli, or agent for `mcp`)
    #[arg(short, long, global = true)]
    pub session: Option<String>,
    /// Print raw JSON results
    #[arg(long, global = true)]
    pub json: bool,
}

impl Opts {
    pub fn target(&self) -> Target {
        Target { key: self.key.clone(), browser: self.browser.clone(), profile: self.profile.clone() }
    }
}

#[derive(Clone, ValueEnum)]
pub enum Answer {
    Accept,
    Dismiss,
}

#[derive(Clone, ValueEnum)]
pub enum Dir {
    Down,
    Up,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// List connected browser profiles.
    Ls,
    /// Connection and session status.
    Status,
    /// List every tab.
    Tabs,
    /// Open a URL in a new tab.
    Open { url: String, /// Open it in the foreground
        #[arg(long)] active: bool },
    /// Take the user's tab into this session.
    Claim { tab: u64 },
    /// Drop a tab from this session.
    Release { tab: u64 },
    /// Close a tab this session opened.
    Close { tab: u64 },
    /// Select a tab in its window.
    Activate { tab: u64 },
    /// Go to a URL, or back, forward, reload.
    Nav { tab: u64, target: String },
    /// Print the page's accessibility snapshot.
    Snapshot {
        tab: u64,
        /// Only interactive elements
        #[arg(short, long)]
        interactive: bool,
        #[arg(long)]
        max_chars: Option<u64>,
        /// Only lines holding this text, with the row or list item around each
        #[arg(long)]
        find: Option<String>,
        /// Only this element and what's inside it
        #[arg(long)]
        r#ref: Option<String>,
    },
    /// Wait until some text shows on the page.
    Wait {
        tab: u64,
        text: String,
        /// Wait for the text to go away instead
        #[arg(long)]
        gone: bool,
        /// How long to wait, at most 60 seconds
        #[arg(long, default_value_t = 10.0)]
        seconds: f64,
    },
    /// Describe one element.
    Inspect { tab: u64, r#ref: String },
    /// Click an element.
    Click { tab: u64, r#ref: String, /// Wait for a download the click starts
        #[arg(long)] download: bool },
    /// Type into a field.
    Type {
        tab: u64,
        r#ref: String,
        text: String,
        /// Keep what the field holds
        #[arg(long)]
        append: bool,
        /// Press Enter afterwards
        #[arg(long)]
        submit: bool,
    },
    /// Press a key combination, e.g. Enter or Control+A.
    Press { tab: u64, keys: String, #[arg(long)] r#ref: Option<String> },
    /// Scroll the page or an element.
    Scroll { tab: u64, #[arg(value_enum, default_value = "down")] direction: Dir, #[arg(long)] r#ref: Option<String> },
    /// Choose options of a select element.
    Select { tab: u64, r#ref: String, #[arg(required = true)] values: Vec<String> },
    /// Hover over an element.
    Hover { tab: u64, r#ref: String },
    /// Drag an element onto another.
    Drag { tab: u64, r#ref: String, to: String },
    /// Set files on a file input.
    Upload { tab: u64, r#ref: String, #[arg(required = true)] paths: Vec<PathBuf> },
    /// Answer a JavaScript dialog.
    Dialog { tab: u64, dialog: String, #[arg(value_enum)] answer: Answer, #[arg(long)] text: Option<String> },
    /// Save a PNG of the tab.
    Screenshot {
        tab: u64,
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Draw the snapshot's refs on the image
        #[arg(long)]
        labels: bool,
    },
    /// List downloads.
    Downloads,
    /// Stream events as JSON lines until Ctrl-C.
    Events,
    /// End the turn: detach the debugger from this session's tabs.
    EndTurn,
    /// Send a raw request (trusted escape hatch).
    Call { method: String, params: Option<String> },
}

pub fn run(cmd: Cmd, o: &Opts) -> Result<(), CallError> {
    if matches!(cmd, Cmd::Ls) {
        return ls(o.json);
    }
    let mut conn = connect(&o.target(), o.session.as_deref().unwrap_or("cli"), "abu-cli")?;
    if matches!(cmd, Cmd::Events) {
        loop {
            if let Some(e) = conn.next_event(Duration::from_secs(3600))? {
                println!("{e}");
            }
        }
    }
    let shot = match &cmd {
        Cmd::Screenshot { tab, output, .. } => Some(output.clone().unwrap_or_else(|| format!("abu-{tab}.png").into())),
        _ => None,
    };
    let (method, params) = request(&cmd)?;
    let result = conn.call(method, params)?;
    if o.json {
        println!("{result}");
    } else if let Some(path) = shot {
        println!("{}", save_png(&result, path)?.display());
    } else {
        println!("{}", render(method, &result));
    }
    Ok(())
}

pub fn connect(t: &Target, session: &str, client: &str) -> Result<Conn, CallError> {
    let hosts = connections();
    Conn::connect(t.find(&hosts)?, session, client)
}

fn request(cmd: &Cmd) -> Result<(&'static str, Value), CallError> {
    Ok(match cmd {
        Cmd::Ls | Cmd::Events => unreachable!(),
        Cmd::Status => ("status", json!({})),
        Cmd::Tabs => ("tabs.list", json!({})),
        Cmd::Open { url, active } => ("tabs.open", json!({"url": url, "active": active})),
        Cmd::Claim { tab } => ("tabs.claim", json!({"tab": tab})),
        Cmd::Release { tab } => ("tabs.release", json!({"tab": tab})),
        Cmd::Close { tab } => ("tabs.close", json!({"tab": tab})),
        Cmd::Activate { tab } => ("tabs.activate", json!({"tab": tab})),
        Cmd::Nav { tab, target } if ["back", "forward", "reload"].contains(&target.as_str()) => {
            ("page.navigate", json!({"tab": tab, "action": target}))
        }
        Cmd::Nav { tab, target } => ("page.navigate", json!({"tab": tab, "url": target})),
        Cmd::Snapshot { tab, interactive, max_chars, find, r#ref } => {
            let mut p = json!({"tab": tab, "interactive": interactive});
            if let Some(n) = max_chars {
                p["max_chars"] = json!(n);
            }
            if let Some(f) = find {
                p["find"] = json!(f);
            }
            if let Some(r) = r#ref {
                p["ref"] = json!(r);
            }
            ("page.snapshot", p)
        }
        Cmd::Wait { tab, text, gone, seconds } => ("page.wait", json!({"tab": tab, "text": text, "gone": gone, "seconds": seconds})),
        Cmd::Inspect { tab, r#ref } => ("page.inspect", json!({"tab": tab, "ref": r#ref})),
        Cmd::Click { tab, r#ref, download } => {
            let mut p = json!({"tab": tab, "ref": r#ref});
            if *download {
                p["expect_download"] = json!(true);
            }
            ("input.click", p)
        }
        Cmd::Type { tab, r#ref, text, append, submit } => {
            ("input.type", json!({"tab": tab, "ref": r#ref, "text": text, "replace": !append, "submit": submit}))
        }
        Cmd::Press { tab, keys, r#ref } => {
            let mut p = json!({"tab": tab, "keys": keys});
            if let Some(r) = r#ref {
                p["ref"] = json!(r);
            }
            ("input.press", p)
        }
        Cmd::Scroll { tab, direction, r#ref } => {
            let d = if matches!(direction, Dir::Up) { "up" } else { "down" };
            let mut p = json!({"tab": tab, "direction": d});
            if let Some(r) = r#ref {
                p["ref"] = json!(r);
            }
            ("input.scroll", p)
        }
        Cmd::Select { tab, r#ref, values } => ("input.select", json!({"tab": tab, "ref": r#ref, "values": values})),
        Cmd::Hover { tab, r#ref } => ("input.hover", json!({"tab": tab, "ref": r#ref})),
        Cmd::Drag { tab, r#ref, to } => ("input.drag", json!({"tab": tab, "ref": r#ref, "to": to})),
        Cmd::Upload { tab, r#ref, paths } => {
            let abs = paths
                .iter()
                .map(|p| std::path::absolute(p).map(|p| p.to_string_lossy().into_owned()))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| CallError::new("bad_request", e.to_string()))?;
            ("files.set", json!({"tab": tab, "ref": r#ref, "paths": abs}))
        }
        Cmd::Dialog { tab, dialog, answer, text } => {
            let mut p = json!({"tab": tab, "dialog": dialog, "accept": matches!(answer, Answer::Accept)});
            if let Some(t) = text {
                p["text"] = json!(t);
            }
            ("dialog.answer", p)
        }
        Cmd::Screenshot { tab, labels, .. } => ("page.screenshot", json!({"tab": tab, "labels": labels})),
        Cmd::Downloads => ("downloads.list", json!({})),
        Cmd::EndTurn => ("turn.end", json!({})),
        // Leaked: the process runs one request, and the other methods are 'static.
        Cmd::Call { method, params } => {
            let p = match params {
                Some(s) => serde_json::from_str(s).map_err(|e| CallError::new("bad_request", format!("params aren't JSON: {e}")))?,
                None => json!({}),
            };
            (Box::leak(method.clone().into_boxed_str()), p)
        }
    })
}

fn save_png(result: &Value, path: PathBuf) -> Result<PathBuf, CallError> {
    let data = result["data"].as_str().unwrap_or("");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|e| CallError::new("internal", format!("bad screenshot data: {e}")))?;
    std::fs::write(&path, bytes).map_err(|e| CallError::new("internal", format!("can't write {}: {e}", path.display())))?;
    Ok(path)
}

/// One line per connection, or a hint when there is none.
pub fn ls_text(hosts: &[crate::client::Host]) -> String {
    if hosts.is_empty() {
        return "no browser is connected: open a browser that has the abu extension".into();
    }
    let rows: Vec<[&str; 4]> = hosts.iter().map(|h| [&*h.key, &*h.browser_name, &*h.profile_name, &*h.email]).collect();
    table(&rows)
}

fn ls(json: bool) -> Result<(), CallError> {
    let hosts = connections();
    if json {
        let v: Vec<Value> = hosts
            .iter()
            .map(|h| json!({"key": h.key, "browser": h.browser, "browser_name": h.browser_name, "profile_dir": h.profile_dir, "profile_name": h.profile_name, "email": h.email}))
            .collect();
        println!("{}", Value::Array(v));
    } else {
        println!("{}", ls_text(&hosts));
    }
    Ok(())
}

fn table<const N: usize>(rows: &[[&str; N]]) -> String {
    let widths: Vec<usize> = (0..N).map(|i| rows.iter().map(|r| r[i].chars().count()).max().unwrap_or(0)).collect();
    rows.iter()
        .map(|r| {
            let cells: Vec<String> = r.iter().enumerate().map(|(i, c)| format!("{c:<w$}", w = widths[i])).collect();
            cells.join("  ").trim_end().to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Human text for a result: tabs as lines, a snapshot's text, an observation's text, else pretty JSON.
pub fn render(method: &str, result: &Value) -> String {
    if method == "tabs.list" {
        let tabs = result["tabs"].as_array().map(Vec::as_slice).unwrap_or_default();
        let ids: Vec<String> = tabs.iter().map(|t| t["tab"].to_string()).collect();
        let held: Vec<String> = tabs
            .iter()
            .map(|t| match t["held"].as_object() {
                Some(h) => format!("{}:{}", h["session"].as_str().unwrap_or("?"), h["how"].as_str().unwrap_or("?")),
                None => "-".into(),
            })
            .collect();
        let rows: Vec<[String; 5]> = tabs
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let s = |k: &str| t[k].as_str().unwrap_or("").to_owned();
                let active = if t["active"] == true { "active" } else { "" };
                [ids[i].clone(), s("window_type"), active.into(), held[i].clone(), format!("{} — {}", s("title"), s("url"))]
            })
            .collect();
        let rows: Vec<[&str; 5]> = rows.iter().map(|r| [&*r[0], &*r[1], &*r[2], &*r[3], &*r[4]]).collect();
        return if rows.is_empty() { "no tabs".into() } else { table(&rows) };
    }
    if method == "page.snapshot" {
        if let Some(s) = result["snapshot"].as_str() {
            let mut out = Vec::new();
            if result["loading"] == true {
                out.push("[the page is still loading: this may be part of it]".to_owned());
            }
            if let Some(n) = result["found"].as_u64() {
                out.push(format!("[found {n}]"));
            }
            out.push(s.to_owned());
            if result["truncated"] == true {
                out.push("[truncated]".into());
            }
            return out.join("\n");
        }
    }
    let Some(obs) = result.get("observation").filter(|o| o.is_object()) else {
        return serde_json::to_string_pretty(result).unwrap_or_default();
    };
    // What the action did, then what the page did: the outcome fields are never hidden by the observation.
    let mut lines: Vec<String> = result
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, _)| !matches!(k.as_str(), "observation" | "untrusted"))
        .map(|(k, v)| format!("{k}: {}", v.as_str().map_or_else(|| v.to_string(), str::to_owned)))
        .collect();
    if let Some(kind) = obs["kind"].as_str() {
        lines.push(format!("observation: {kind}, revision {}, settled {}", obs["revision"], obs["settled"]));
    }
    if let Some(t) = obs["text"].as_str().filter(|t| !t.is_empty()) {
        lines.push(t.to_owned());
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_are_aligned() {
        let r = json!({"tabs": [
            {"tab": 5, "window_type": "normal", "active": true, "held": null, "title": "A", "url": "https://a"},
            {"tab": 412, "window_type": "app", "active": false, "held": {"session": "cli", "how": "opened"}, "title": "B", "url": "https://b"}]});
        assert_eq!(render("tabs.list", &r), "5    normal  active  -           A — https://a\n412  app             cli:opened  B — https://b");
    }

    #[test]
    fn observation_text_wins() {
        let r = json!({"check": "differs", "value": "old", "delivered": false, "observation": {"kind": "diff", "revision": 3, "settled": true, "text": "@@ x"}});
        assert_eq!(render("input.type", &r), "check: differs\ndelivered: false\nvalue: old\nobservation: diff, revision 3, settled true\n@@ x");
    }
}

/// `abu setup [browser]`: unpack the extension, register the host, and say how to load the extension.
pub fn setup(browser: Option<&str>, force: bool) -> Result<(), String> {
    let scan = setup::scan();
    let me = setup::this_binary().map_err(|e| format!("{e}: run abu from its installed path"))?;
    let chosen: Vec<&setup::BrowserState> = match browser {
        Some(key) => {
            let k = crate::identity::kind(&key.to_lowercase()).ok_or_else(|| {
                let known: Vec<&str> = crate::identity::KINDS.iter().map(|k| k.key).collect();
                format!("unknown browser {key:?} (known: {})", known.join(", "))
            })?;
            let found: Vec<_> = scan.browsers.iter().filter(|b| b.kind == k).collect();
            if found.is_empty() {
                return Err(format!("{} isn't installed: no {} on PATH and no {}", k.name, k.commands[0], setup::tilde(&crate::identity::default_user_data_dir(k))));
            }
            found
        }
        None if scan.browsers.is_empty() => {
            return Err("no Chromium browser found: install Brave, Chrome, Chromium, Edge, Vivaldi or Helium first".into());
        }
        None => scan.browsers.iter().collect(),
    };
    let changed = setup::unpack(&scan.ext_dir).map_err(|e| format!("can't unpack the extension: {e}"))?;
    println!("Extension {} {}", if changed { "unpacked to" } else { "already up to date in" }, setup::tilde(&scan.ext_dir));
    if let Some(hint) = setup::reload_hint(changed, &chosen) {
        println!("{hint}");
    }
    let (mut failed, mut load) = (false, vec![]);
    for b in chosen {
        if let Some(why) = &b.unsupported {
            println!("{}: skipped. {why}", b.title());
            continue;
        }
        match setup::register(&b.manifest_path, &me, force) {
            Ok(()) => println!("{}: registered, wrote {}", b.title(), setup::tilde(&b.manifest_path)),
            Err(e) => {
                failed = true;
                let hint = if matches!(e, setup::RegisterError::Foreign(_)) { format!(" Run `abu setup {} --force` to replace it.", b.kind.key) } else { String::new() };
                println!("{}: not registered, {e}.{hint}", b.title());
                continue;
            }
        }
        if b.profiles.is_empty() || b.profiles.iter().any(|p| !matches!(p.ext, setup::Ext::On { .. })) {
            load.push(b.title());
        }
    }
    if !load.is_empty() {
        println!("\nLoad the extension in {} (once per profile):", load.join(", "));
        for (i, s) in setup::load_steps(&scan.ext_dir).iter().enumerate() {
            println!("  {}. {s}", i + 1);
        }
    }
    if failed { Err("some browsers were not set up".into()) } else { Ok(()) }
}

/// `abu doctor`: the status as text. True when a profile is connected and nothing is broken.
pub fn doctor() -> bool {
    let scan = setup::scan();
    if scan.browsers.is_empty() {
        println!("No Chromium browser found. Install Brave, Chrome, Chromium, Edge, Vivaldi or Helium, then run `abu setup`.");
    }
    for b in &scan.browsers {
        println!("{}  {}", b.title(), b.status(&scan.ext_dir).label());
        println!("  Data folder  {}", setup::tilde(&b.user_data_dir));
        println!("  Host         {}", b.manifest.label());
        for p in &b.profiles {
            let who = if p.profile.email.is_empty() { p.profile.name.clone() } else { format!("{} ({})", p.profile.name, p.profile.email) };
            println!("  Profile      {who}: {}", p.label());
        }
        print_problems(&b.problems(&scan.ext_dir));
    }
    print_problems(&scan.general_problems());
    let ok = scan.healthy();
    println!("\n{}", if ok { format!("{} connected.", match scan.connected() { 1 => "1 profile".into(), n => format!("{n} profiles") }) } else { "Not ready: no profile is connected, or something above is an error.".into() });
    ok
}

fn print_problems(problems: &[setup::Problem]) {
    for p in problems {
        let tag = match p.level {
            setup::Level::Error => "error",
            setup::Level::Action => "to do",
            setup::Level::Info => "note",
        };
        println!("  [{tag}] {}", p.text);
        if !p.fix.is_empty() {
            println!("          {}", p.fix);
        }
    }
}
