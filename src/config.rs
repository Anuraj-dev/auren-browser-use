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
}

impl Default for Config {
    fn default() -> Self {
        Config { allow: vec![], block: vec![], upload_dirs: vec![], idle_detach: 30 }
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
            *h = h.trim().trim_start_matches("*.").trim_end_matches('.').to_ascii_lowercase();
        }
        list.retain(|h| !h.is_empty());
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

/// Whether a URL may be opened or acted on.
pub fn allows(c: &Config, url: &str) -> bool {
    if url == "about:blank" {
        return true;
    }
    let Some(host) = http_host(url) else { return false };
    let covers = |pat: &String| host == *pat || host.ends_with(&format!(".{pat}"));
    !c.block.iter().any(covers) && (c.allow.is_empty() || c.allow.iter().any(covers))
}

/// The lowercase host of an http(s) URL.
fn http_host(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    let host = if host_port.starts_with('[') {
        host_port.split(']').next()?.trim_start_matches('[')
    } else {
        host_port.split(':').next()?
    };
    (!host.is_empty()).then(|| host.trim_end_matches('.').to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_lists() {
        let c = Config { block: vec!["bank.com".into()], ..Config::default() };
        assert!(allows(&c, "https://example.com/x"));
        assert!(allows(&c, "about:blank"));
        assert!(!allows(&c, "https://bank.com/"));
        assert!(!allows(&c, "https://login.BANK.com./"));
        assert!(allows(&c, "https://notbank.com/"));
        assert!(!allows(&c, "https://user:pw@bank.com:8443/"));
        assert!(!allows(&c, "file:///etc/passwd"));
        assert!(!allows(&c, "javascript:alert(1)"));
        let only = Config { allow: vec!["discord.com".into()], ..Config::default() };
        assert!(allows(&only, "https://discord.com/channels/1"));
        assert!(!allows(&only, "https://evil.com/?discord.com"));
        assert!(!allows(&only, "https://discord.com.evil.com/"));
    }

    #[test]
    fn bad_config_is_an_error() {
        assert!(toml::from_str::<Config>("blok = [\"x\"]").is_err());
        let c: Config = toml::from_str("block = [\"a.com\"]").unwrap();
        assert_eq!(c.idle_detach, 30);
    }
}
