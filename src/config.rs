//! `$XDG_CONFIG_HOME/abu/config.toml`: site lists, upload folders, idle detach time.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Hosts that may be acted on (empty: all but the blocked ones). `example.com` covers its subdomains.
    pub allow: Vec<String>,
    /// Hosts that may never be acted on. Wins over `allow`.
    pub block: Vec<String>,
    /// Folders files may be uploaded from. Empty: uploads are off.
    pub upload_dirs: Vec<String>,
    /// Seconds without page work before the debugger is detached.
    pub idle_detach: u32,
    /// Let MCP agents click and drop at page coordinates (for canvases and the like). Off: refs only.
    pub mcp_coordinates: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config { allow: vec![], block: vec![], upload_dirs: vec![], idle_detach: 30, mcp_coordinates: false }
    }
}

pub fn path() -> PathBuf {
    let base = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(v) if std::path::Path::new(&v).is_absolute() => PathBuf::from(v),
        _ => crate::identity::home().join(".config"),
    };
    base.join("abu").join("config.toml")
}

/// The config, or the defaults when there's no file. A file that doesn't parse is an error: a typo in a
/// block list must not silently allow everything.
pub fn load() -> Result<Config, String> {
    let p = path();
    let text = match std::fs::read_to_string(&p) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(e) => return Err(format!("can't read {}: {e}", p.display())),
    };
    let mut c: Config = toml::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))?;
    for list in [&mut c.allow, &mut c.block] {
        for h in list.iter_mut() {
            *h = h.trim().trim_start_matches("*.").trim_end_matches('.').to_lowercase();
            // A bad pattern must not quietly widen what's allowed (an empty allow list allows everything).
            if h.is_empty() || h.contains(|ch: char| ch.is_whitespace() || "/:@\\?#%*".contains(ch)) {
                return Err(format!("{}: {h:?} isn't a host name (site lists take hosts like example.com)", p.display()));
            }
        }
    }
    c.upload_dirs = c
        .upload_dirs
        .iter()
        .map(|d| match d.strip_prefix("~/") {
            Some(rest) => crate::identity::home().join(rest),
            None => PathBuf::from(d),
        })
        .filter(|d| d.is_absolute())
        .map(|d| std::fs::canonicalize(&d).unwrap_or(d).to_string_lossy().into_owned())
        .collect();
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bad_config_is_an_error() {
        assert!(toml::from_str::<Config>("blok = [\"x\"]").is_err());
        let c: Config = toml::from_str("block = [\"a.com\"]").unwrap();
        assert_eq!(c.idle_detach, 30);
    }

    #[test]
    fn bad_patterns_are_errors() {
        let dir = std::env::temp_dir().join(format!("abu-cfg-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("abu")).unwrap();
        // SAFETY: tests in this module don't read the environment concurrently with this one.
        unsafe { std::env::set_var("XDG_CONFIG_HOME", &dir) };
        for bad in ["allow = [\"\"]", "block = [\"https://bank.com\"]", "block = [\"bank.com/x\"]"] {
            std::fs::write(dir.join("abu/config.toml"), bad).unwrap();
            assert!(load().is_err(), "{bad}");
        }
        std::fs::write(dir.join("abu/config.toml"), "block = [\"*.Bank.com.\"]").unwrap();
        assert_eq!(load().unwrap().block, vec!["bank.com"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
