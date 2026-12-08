//! Setting abu up: which browsers are installed, whether each can start abu and has the extension, and what
//! to do about what's missing. `scan()` reads the machine; everything below it takes explicit paths.

use crate::client::{Conn, connections};
use crate::identity::{self, EXTENSION_ID, HOST_NAME, Kind, Profile};
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::fmt;
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const EXTENSION_FILES: [(&str, &[u8]); 2] = [
    ("manifest.json", include_bytes!("../extension/dist/manifest.json")),
    ("background.js", include_bytes!("../extension/dist/background.js")),
];

/// What a browser's native messaging manifest for abu says.
#[derive(Debug, Clone, PartialEq)]
pub enum Manifest {
    Missing,
    Ok,
    /// Starts this abu, but allows a different extension ID.
    Outdated,
    /// Starts another program (the path it names).
    Elsewhere(String),
    Unreadable(String),
}

impl Manifest {
    pub fn label(&self) -> &'static str {
        match self {
            Manifest::Ok => "Registered",
            Manifest::Missing => "Not registered",
            Manifest::Outdated => "Registered for a different extension ID",
            Manifest::Elsewhere(_) => "Starts another program",
            Manifest::Unreadable(_) => "Can't read the file",
        }
    }
}

/// Our extension in one profile.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ext {
    Missing,
    Disabled,
    /// Enabled; `ours` when it loads from abu's unpacked folder.
    On { ours: bool },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProfileState {
    pub profile: Profile,
    pub ext: Ext,
    pub connected: bool,
    /// "Allow access to file URLs", known only while connected.
    pub file_access: Option<bool>,
}

impl ProfileState {
    pub fn label(&self) -> &'static str {
        match (self.connected, self.ext) {
            (true, _) => "Connected",
            (_, Ext::On { .. }) => "Loaded, not connected",
            (_, Ext::Disabled) => "Turned off",
            (_, Ext::Missing) => "Not loaded",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BrowserState {
    pub kind: &'static Kind,
    /// The command that starts it, when one is on PATH.
    pub command: Option<String>,
    pub user_data_dir: PathBuf,
    pub manifest_path: PathBuf,
    pub manifest: Manifest,
    /// Why abu can't be set up for it (sandboxed builds).
    pub unsupported: Option<String>,
    pub profiles: Vec<ProfileState>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Scan {
    pub browsers: Vec<BrowserState>,
    pub ext_dir: PathBuf,
    pub config_path: PathBuf,
    pub uploads_on: bool,
}

/// A live connection, as far as setup cares.
#[derive(Debug, Clone)]
pub struct Live {
    pub browser: String,
    pub user_data_dir: String,
    pub profile_dir: String,
    pub file_access: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error,
    Action,
    Info,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub level: Level,
    pub text: String,
    pub fix: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Status {
    Connected,
    Ready,
    NeedsSetup,
    Error,
    Unsupported,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Connected => "connected",
            Status::Ready => "ready",
            Status::NeedsSetup => "needs setup",
            Status::Error => "error",
            Status::Unsupported => "unsupported",
        }
    }
}

#[derive(Debug)]
pub enum RegisterError {
    /// The manifest starts another program (its path); pass `force` to replace it.
    Foreign(String),
    Io(String),
}

impl fmt::Display for RegisterError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            RegisterError::Foreign(p) => write!(f, "the host entry starts {p}, not this abu"),
            RegisterError::Io(e) => f.write_str(e),
        }
    }
}

// ---- reading the machine ----

pub fn this_binary() -> PathBuf {
    std::env::current_exe().and_then(std::fs::canonicalize).unwrap_or_else(|_| PathBuf::from("abu"))
}

/// `$XDG_DATA_HOME/abu/extension`.
pub fn extension_dir() -> PathBuf {
    let base = match std::env::var_os("XDG_DATA_HOME") {
        Some(v) if Path::new(&v).is_absolute() => PathBuf::from(v),
        _ => identity::home().join(".local/share"),
    };
    base.join("abu").join("extension")
}

/// The path with the home folder written as `~`.
pub fn tilde(p: &Path) -> String {
    match p.strip_prefix(identity::home()) {
        Ok(rest) if identity::home() != Path::new("/") => format!("~/{}", rest.display()),
        _ => p.display().to_string(),
    }
}

pub fn scan() -> Scan {
    let (me, ext_dir) = (this_binary(), extension_dir());
    let path = std::env::var_os("PATH").unwrap_or_default();
    let live = live_hosts();
    let browsers = identity::KINDS
        .iter()
        .filter_map(|k| {
            let found = k.commands.iter().find_map(|c| on_path(c, &path).map(|p| (c.to_string(), p)));
            let udd = identity::default_user_data_dir(k);
            (found.is_some() || udd.is_dir()).then(|| inspect(k, found, udd, &me, &ext_dir, &live))
        })
        .collect();
    let config_path = crate::config::path();
    let uploads_on = crate::config::load().is_ok_and(|c| !c.upload_dirs.is_empty());
    Scan { browsers, ext_dir, config_path, uploads_on }
}

fn on_path(cmd: &str, path: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(path)
        .map(|d| d.join(cmd))
        .find(|p| p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}

/// Live connections, each asked once for its file-access setting (a host that doesn't answer in 3 s is
/// listed without it).
fn live_hosts() -> Vec<Live> {
    let hosts = connections();
    let (tx, rx) = mpsc::channel();
    for (i, h) in hosts.iter().cloned().enumerate() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let status = Conn::connect(&h, "abu-setup", "abu-setup").and_then(|mut c| c.call("status", json!({})));
            let _ = tx.send((i, status.ok().and_then(|r| r["file_access"].as_bool())));
        });
    }
    drop(tx);
    let mut access = vec![None; hosts.len()];
    let deadline = Instant::now() + Duration::from_secs(3);
    while let Ok((i, v)) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        access[i] = v;
    }
    hosts
        .into_iter()
        .zip(access)
        .map(|(h, file_access)| Live { browser: h.browser, user_data_dir: h.user_data_dir, profile_dir: h.profile_dir, file_access })
        .collect()
}

fn same_dir(a: &Path, b: &Path) -> bool {
    std::fs::canonicalize(a).unwrap_or_else(|_| a.into()) == std::fs::canonicalize(b).unwrap_or_else(|_| b.into())
}

/// Everything about one installed browser. `found` is the command that starts it and where it was found.
pub fn inspect(
    kind: &'static Kind,
    found: Option<(String, PathBuf)>,
    user_data_dir: PathBuf,
    me: &Path,
    ext_dir: &Path,
    live: &[Live],
) -> BrowserState {
    let manifest_path = user_data_dir.join("NativeMessagingHosts").join(format!("{HOST_NAME}.json"));
    let profiles = identity::profiles(&user_data_dir)
        .into_iter()
        .map(|profile| {
            let hit = live.iter().find(|l| {
                l.browser == kind.key && l.profile_dir == profile.dir && same_dir(Path::new(&l.user_data_dir), &user_data_dir)
            });
            let ext = ext_state(&user_data_dir.join(&profile.dir), ext_dir);
            ProfileState { profile, ext, connected: hit.is_some(), file_access: hit.and_then(|l| l.file_access) }
        })
        .collect();
    BrowserState {
        kind,
        unsupported: found.as_ref().and_then(|(_, p)| unsupported_reason(p, &identity::home())),
        command: found.map(|(c, _)| c),
        manifest: manifest_state(&manifest_path, me),
        manifest_path,
        user_data_dir,
        profiles,
    }
}

/// Sandboxed builds can't start abu: the sandbox hides it from the browser.
pub fn unsupported_reason(cmd: &Path, home: &Path) -> Option<String> {
    let real = std::fs::canonicalize(cmd).unwrap_or_else(|_| cmd.into());
    let under = |p: &Path, roots: &[&Path]| roots.iter().any(|r| p.starts_with(r));
    let flatpak = [Path::new("/var/lib/flatpak"), &home.join(".local/share/flatpak")];
    let snap = [Path::new("/snap"), Path::new("/var/lib/snapd/snap")];
    if under(cmd, &flatpak) || under(&real, &flatpak) {
        Some("Flatpak build: its sandbox keeps the browser from starting abu. Use a regular install.".into())
    } else if under(cmd, &snap) || under(&real, &snap) {
        Some("Snap build: its sandbox keeps the browser from starting abu. Use a regular install.".into())
    } else {
        None
    }
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn expected_origins() -> Value {
    json!([format!("chrome-extension://{EXTENSION_ID}/")])
}

pub fn manifest_state(path: &Path, me: &Path) -> Manifest {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Manifest::Missing,
        Err(e) => return Manifest::Unreadable(e.to_string()),
    };
    let Ok(v) = serde_json::from_slice::<Value>(&bytes) else { return Manifest::Unreadable("it isn't valid JSON".into()) };
    let target = v["path"].as_str().unwrap_or("");
    if !same_dir(Path::new(target), me) {
        return Manifest::Elsewhere(target.to_owned());
    }
    if v["allowed_origins"] == expected_origins() { Manifest::Ok } else { Manifest::Outdated }
}

/// Our extension in a profile folder: Secure Preferences first (where unpacked extensions are kept), then Preferences.
pub fn ext_state(profile_dir: &Path, ext_dir: &Path) -> Ext {
    for file in ["Secure Preferences", "Preferences"] {
        let Some(v) = read_json(&profile_dir.join(file)) else { continue };
        let Some(e) = v.pointer(&format!("/extensions/settings/{EXTENSION_ID}")) else { continue };
        let reasons = match &e["disable_reasons"] {
            Value::Number(n) => n.as_i64() != Some(0),
            Value::Array(a) => !a.is_empty(),
            _ => false,
        };
        if reasons || e["state"].as_i64() == Some(0) {
            return Ext::Disabled;
        }
        let ours = e["path"].as_str().is_some_and(|p| same_dir(Path::new(p), ext_dir));
        return Ext::On { ours };
    }
    Ext::Missing
}

// ---- doing things ----

/// Writes a file next to its final name, then renames it over: readers never see half a file.
fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = path.with_file_name(format!(".{name}.tmp"));
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o644).open(&tmp)?;
    f.write_all(bytes)?;
    drop(f);
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644))?;
    std::fs::rename(&tmp, path)
}

/// Writes the manifest that lets the browser start `me`. Refuses to replace a manifest that starts another
/// program unless `force`.
pub fn register(manifest_path: &Path, me: &Path, force: bool) -> Result<(), RegisterError> {
    if let (false, Manifest::Elsewhere(p)) = (force, manifest_state(manifest_path, me)) {
        return Err(RegisterError::Foreign(p));
    }
    let manifest = json!({
        "name": HOST_NAME,
        "description": "Auren Browser Use: lets local agents work in this browser",
        "path": me,
        "type": "stdio",
        "allowed_origins": expected_origins(),
    });
    let io = |e: io::Error| RegisterError::Io(format!("can't write {}: {e}", manifest_path.display()));
    std::fs::create_dir_all(manifest_path.parent().unwrap_or(Path::new("."))).map_err(io)?;
    write_atomic(manifest_path, &serde_json::to_vec_pretty(&manifest).unwrap()).map_err(io)
}

/// Writes the embedded extension into `dir`, touching only files whose content differs. True if any changed.
pub fn unpack(dir: &Path) -> io::Result<bool> {
    std::fs::create_dir_all(dir)?;
    let mut changed = false;
    for (name, bytes) in EXTENSION_FILES {
        let p = dir.join(name);
        if std::fs::read(&p).ok().as_deref() != Some(bytes) {
            write_atomic(&p, bytes)?;
            changed = true;
        }
    }
    Ok(changed)
}

/// The same four steps in every browser.
pub fn load_steps(dir: &Path) -> Vec<String> {
    vec![
        "Open chrome://extensions (type it in the address bar).".into(),
        "Turn on Developer mode, top right.".into(),
        format!("Choose Load unpacked and pick this folder: {}", tilde(dir)),
        "Open Details for Auren Browser Use and turn on Allow access to file URLs. Uploads need it.".into(),
    ]
}

// ---- what's wrong, and what to do ----

impl BrowserState {
    pub fn name(&self) -> &'static str {
        self.kind.name
    }

    fn count(&self, f: impl Fn(&ProfileState) -> bool) -> usize {
        self.profiles.iter().filter(|p| f(p)).count()
    }

    pub fn connected(&self) -> usize {
        self.count(|p| p.connected)
    }

    pub fn problems(&self, ext_dir: &Path) -> Vec<Problem> {
        let name = self.name();
        let mut out = Vec::new();
        let mut add = |level, text: String, fix: String| out.push(Problem { level, text, fix });
        if let Some(why) = &self.unsupported {
            add(Level::Info, why.clone(), String::new());
            return out;
        }
        let register = format!("Press r, or run: abu setup {}", self.kind.key);
        match &self.manifest {
            Manifest::Ok => {}
            Manifest::Missing => add(Level::Action, format!("Not registered: {name} can't start abu yet"), register),
            Manifest::Outdated => add(Level::Action, format!("{name} allows a different extension than this abu's"), register),
            Manifest::Elsewhere(p) => add(
                Level::Error,
                format!("{name} starts another program for abu: {p}"),
                format!("Press r to replace it, or run: abu setup {} --force", self.kind.key),
            ),
            Manifest::Unreadable(e) => add(
                Level::Error,
                format!("Can't read {}: {e}", tilde(&self.manifest_path)),
                "Check the file's permissions, then press r to write it again.".into(),
            ),
        }
        let total = self.profiles.len();
        let which = |n: usize, one: &ProfileState| match n {
            1 => one.profile.name.clone(),
            n if n == total => format!("all {total} profiles"),
            n => format!("{n} of {total} profiles"),
        };
        let pick = |f: &dyn Fn(&ProfileState) -> bool| -> Option<(usize, &ProfileState)> {
            self.profiles.iter().find(|p| f(p)).map(|p| (self.count(|q| f(q)), p))
        };
        if let Some((n, p)) = pick(&|p| p.ext == Ext::Missing) {
            add(
                Level::Action,
                format!("Extension not loaded in {}", which(n, p)),
                format!("Press e for the steps, or run: abu setup {}", self.kind.key),
            );
        }
        if let Some((n, p)) = pick(&|p| p.ext == Ext::Disabled) {
            add(Level::Action, format!("Extension turned off in {}", which(n, p)), "Turn on Auren Browser Use in chrome://extensions.".into());
        }
        if let Some((n, p)) = pick(&|p| p.ext == (Ext::On { ours: false })) {
            add(
                Level::Info,
                format!("Extension loads from another folder in {}", which(n, p)),
                format!("It works, but won't update with abu. To switch, remove it and load {}.", tilde(ext_dir)),
            );
        }
        if let Some((n, p)) = pick(&|p| p.connected && p.file_access == Some(false)) {
            add(
                Level::Action,
                format!("Connected, but file access is off in {}", which(n, p)),
                "Turn on Allow access to file URLs for Auren Browser Use in chrome://extensions, needed for uploads.".into(),
            );
        }
        out.sort_by_key(|p| p.level);
        out
    }

    pub fn status(&self, ext_dir: &Path) -> Status {
        if self.unsupported.is_some() {
            Status::Unsupported
        } else if self.problems(ext_dir).iter().any(|p| p.level == Level::Error) {
            Status::Error
        } else if self.manifest != Manifest::Ok {
            Status::NeedsSetup
        } else if self.connected() > 0 {
            Status::Connected
        } else if self.profiles.iter().any(|p| matches!(p.ext, Ext::On { .. })) {
            Status::Ready
        } else {
            Status::NeedsSetup
        }
    }
}

impl Scan {
    pub fn connected(&self) -> usize {
        self.browsers.iter().map(BrowserState::connected).sum()
    }

    /// Problems that aren't about one browser.
    pub fn general_problems(&self) -> Vec<Problem> {
        if self.uploads_on {
            return vec![];
        }
        vec![Problem {
            level: Level::Info,
            text: "Uploads are off".into(),
            fix: format!("To let agents upload files, list folders in upload_dirs in {}.", tilde(&self.config_path)),
        }]
    }

    /// Something is connected and nothing is broken.
    pub fn healthy(&self) -> bool {
        self.connected() > 0 && self.browsers.iter().all(|b| b.status(&self.ext_dir) != Status::Error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("abu-setup-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn brave() -> &'static Kind {
        identity::kind("brave").unwrap()
    }

    #[test]
    fn manifest_states() {
        let d = tmp("manifest");
        let (m, me) = (d.join("NativeMessagingHosts/dev.auren.abu.json"), d.join("abu"));
        fs::write(&me, "").unwrap();
        assert_eq!(manifest_state(&m, &me), Manifest::Missing);
        register(&m, &me, false).unwrap();
        assert_eq!(manifest_state(&m, &me), Manifest::Ok);
        assert_eq!(fs::metadata(&m).unwrap().permissions().mode() & 0o777, 0o644);
        let v: Value = read_json(&m).unwrap();
        assert_eq!(v["name"], HOST_NAME);
        assert_eq!(v["allowed_origins"], json!([format!("chrome-extension://{EXTENSION_ID}/")]));
        // Another extension ID is allowed too: not ok.
        let mut other = v.clone();
        other["allowed_origins"] = json!(["chrome-extension://x/", format!("chrome-extension://{EXTENSION_ID}/")]);
        fs::write(&m, other.to_string()).unwrap();
        assert_eq!(manifest_state(&m, &me), Manifest::Outdated);
        other["path"] = json!("/opt/other/abu");
        fs::write(&m, other.to_string()).unwrap();
        assert_eq!(manifest_state(&m, &me), Manifest::Elsewhere("/opt/other/abu".into()));
        fs::write(&m, "{nope").unwrap();
        assert!(matches!(manifest_state(&m, &me), Manifest::Unreadable(_)));
    }

    #[test]
    fn register_keeps_another_programs_manifest() {
        let d = tmp("register");
        let (m, me) = (d.join("Host/dev.auren.abu.json"), d.join("abu"));
        fs::create_dir_all(m.parent().unwrap()).unwrap();
        fs::write(&m, json!({"name": HOST_NAME, "path": "/opt/other/abu", "type": "stdio"}).to_string()).unwrap();
        let before = fs::read(&m).unwrap();
        assert!(matches!(register(&m, &me, false), Err(RegisterError::Foreign(p)) if p == "/opt/other/abu"));
        assert_eq!(fs::read(&m).unwrap(), before);
        register(&m, &me, true).unwrap();
        assert_eq!(manifest_state(&m, &me), Manifest::Ok);
        assert!(!m.with_file_name(".dev.auren.abu.json.tmp").exists());
    }

    #[test]
    fn unpack_writes_only_what_differs() {
        let d = tmp("unpack").join("abu/extension");
        assert!(unpack(&d).unwrap());
        assert_eq!(fs::read(d.join("background.js")).unwrap(), EXTENSION_FILES[1].1);
        let before = fs::metadata(d.join("manifest.json")).unwrap().modified().unwrap();
        assert!(!unpack(&d).unwrap());
        assert_eq!(fs::metadata(d.join("manifest.json")).unwrap().modified().unwrap(), before);
        fs::write(d.join("background.js"), "old").unwrap();
        assert!(unpack(&d).unwrap());
        assert_eq!(fs::read(d.join("background.js")).unwrap(), EXTENSION_FILES[1].1);
    }

    fn settings(entry: Value) -> String {
        json!({"extensions": {"settings": {EXTENSION_ID: entry}}}).to_string()
    }

    #[test]
    fn extension_state_from_preferences() {
        let d = tmp("ext");
        let ext = d.join("data/abu/extension");
        assert_eq!(ext_state(&d, &ext), Ext::Missing);
        fs::write(d.join("Preferences"), json!({"extensions": {"settings": {"other": {}}}}).to_string()).unwrap();
        assert_eq!(ext_state(&d, &ext), Ext::Missing);
        fs::write(d.join("Preferences"), settings(json!({"path": "/elsewhere", "state": 1}))).unwrap();
        assert_eq!(ext_state(&d, &ext), Ext::On { ours: false });
        // Secure Preferences wins.
        fs::create_dir_all(&ext).unwrap();
        fs::write(d.join("Secure Preferences"), settings(json!({"path": ext, "state": 1, "disable_reasons": 0}))).unwrap();
        assert_eq!(ext_state(&d, &ext), Ext::On { ours: true });
        fs::write(d.join("Secure Preferences"), settings(json!({"path": ext, "state": 1, "disable_reasons": 1}))).unwrap();
        assert_eq!(ext_state(&d, &ext), Ext::Disabled);
        fs::write(d.join("Secure Preferences"), settings(json!({"path": ext, "state": 0}))).unwrap();
        assert_eq!(ext_state(&d, &ext), Ext::Disabled);
    }

    #[test]
    fn inspect_a_browser_and_list_its_problems() {
        let d = tmp("inspect");
        let (udd, me, ext) = (d.join("brave"), d.join("abu"), d.join("ext"));
        fs::write(&me, "").unwrap();
        fs::create_dir_all(udd.join("Default")).unwrap();
        fs::create_dir_all(udd.join("Profile 2")).unwrap();
        fs::write(
            udd.join("Local State"),
            json!({"profile": {"info_cache": {
                "Default": {"name": "Personal", "user_name": "me@example.com"},
                "Profile 2": {"name": "Work", "user_name": ""}}}}).to_string(),
        )
        .unwrap();
        fs::write(udd.join("Default/Secure Preferences"), settings(json!({"path": ext, "state": 1}))).unwrap();
        let live = [Live {
            browser: "brave".into(),
            user_data_dir: udd.to_string_lossy().into(),
            profile_dir: "Default".into(),
            file_access: Some(false),
        }];
        let b = inspect(brave(), Some(("brave".into(), "/usr/bin/brave".into())), udd.clone(), &me, &ext, &live);
        assert_eq!(b.manifest, Manifest::Missing);
        assert_eq!(b.manifest_path, udd.join("NativeMessagingHosts/dev.auren.abu.json"));
        assert_eq!((b.profiles[0].connected, b.profiles[1].connected), (true, false));
        assert_eq!((b.profiles[0].ext, b.profiles[1].ext), (Ext::On { ours: true }, Ext::Missing));
        let texts: Vec<String> = b.problems(&ext).into_iter().map(|p| p.text).collect();
        assert!(texts[0].starts_with("Not registered: Brave can't start abu yet"));
        assert!(texts.contains(&"Extension not loaded in Work".to_string()));
        assert!(texts.iter().any(|t| t.starts_with("Connected, but file access is off")));
        assert_eq!(b.status(&ext), Status::NeedsSetup);
        register(&b.manifest_path, &me, false).unwrap();
        let b = inspect(brave(), None, udd, &me, &ext, &live);
        assert_eq!(b.status(&ext), Status::Connected);
    }

    #[test]
    fn sandboxed_builds_are_unsupported() {
        let home = Path::new("/home/u");
        assert!(unsupported_reason(Path::new("/var/lib/flatpak/exports/bin/com.brave.Browser"), home).unwrap().starts_with("Flatpak"));
        assert!(unsupported_reason(Path::new("/home/u/.local/share/flatpak/exports/bin/x"), home).is_some());
        assert!(unsupported_reason(Path::new("/snap/bin/chromium"), home).unwrap().starts_with("Snap"));
        assert!(unsupported_reason(Path::new("/usr/bin/brave"), home).is_none());
    }

    #[test]
    fn extension_dir_follows_xdg_data_home() {
        // The only test that sets XDG_DATA_HOME.
        // SAFETY: no other test in this crate reads or writes it.
        unsafe { std::env::set_var("XDG_DATA_HOME", "/tmp/xdg-data") };
        assert_eq!(extension_dir(), PathBuf::from("/tmp/xdg-data/abu/extension"));
        unsafe { std::env::remove_var("XDG_DATA_HOME") };
    }
}
