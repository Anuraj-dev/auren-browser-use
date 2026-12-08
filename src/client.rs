//! A client of the host socket: discovery of live hosts, selection, and a blocking connection.

use crate::{identity::socket_dir, proto};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::fmt;
use std::io::{self, BufReader};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

/// An expect_download click can take ~75 s.
const CALL_TIMEOUT: Duration = Duration::from_secs(120);

/// A live host, from its sidecar file.
#[derive(Clone, Debug)]
pub struct Host {
    pub key: String,
    pub browser: String,
    pub browser_name: String,
    pub user_data_dir: String,
    pub profile_dir: String,
    pub profile_name: String,
    pub email: String,
    pub socket: PathBuf,
}

/// An error reply, or a local failure phrased the same way.
#[derive(Debug)]
pub struct CallError {
    pub code: String,
    pub message: String,
    pub applied: Option<String>,
    #[allow(dead_code)] // carried for front ends that show it
    pub data: Option<Value>,
}

impl CallError {
    pub fn new(code: &str, message: impl Into<String>) -> CallError {
        CallError { code: code.into(), message: message.into(), applied: None, data: None }
    }
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)?;
        match &self.applied {
            Some(a) => write!(f, " (applied: {a})"),
            None => Ok(()),
        }
    }
}

fn alive(pid: i32) -> bool {
    pid > 0 && (unsafe { libc::kill(pid, 0) } == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM))
}

/// Every live host: a sidecar whose socket exists and whose process is alive.
pub fn connections() -> Vec<Host> {
    let Ok(rd) = std::fs::read_dir(socket_dir()) else { return vec![] };
    let mut sides: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
    sides.sort();
    let mut out = vec![];
    for side in sides {
        let Some(d) = std::fs::read(&side).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { continue };
        let socket = side.with_extension("sock");
        if !socket.exists() || !alive(d["pid"].as_i64().unwrap_or(0) as i32) {
            continue;
        }
        let s = |k: &str| d[k].as_str().unwrap_or("").to_owned();
        out.push(Host {
            key: s("key"),
            browser: s("browser"),
            browser_name: s("browser_name"),
            user_data_dir: s("user_data_dir"),
            profile_dir: s("profile_dir"),
            profile_name: s("profile_name"),
            email: s("email"),
            socket,
        });
    }
    out
}

/// Which connection is wanted: a key, or a browser key and a profile (folder, name or email).
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Target {
    pub key: Option<String>,
    pub browser: Option<String>,
    pub profile: Option<String>,
}

impl Target {
    /// `<key>`, `<browser>` or `<browser>:<profile>`, as an agent writes it.
    pub fn parse(spec: &str, hosts: &[Host]) -> Target {
        if hosts.iter().any(|h| h.key == spec) {
            return Target { key: Some(spec.into()), ..Target::default() };
        }
        match spec.split_once(':') {
            Some((b, p)) => Target { browser: Some(b.into()), profile: Some(p.into()), ..Target::default() },
            None => Target { browser: Some(spec.into()), ..Target::default() },
        }
    }

    pub fn find<'a>(&self, hosts: &'a [Host]) -> Result<&'a Host, CallError> {
        let want = self.profile.as_deref().unwrap_or("").to_lowercase();
        let browser = self.browser.as_deref().map(str::to_lowercase);
        let hits: Vec<&Host> = hosts
            .iter()
            .filter(|h| self.key.as_ref().is_none_or(|k| *k == h.key))
            .filter(|h| browser.as_ref().is_none_or(|b| *b == h.browser))
            .filter(|h| want.is_empty() || [&h.profile_dir, &h.profile_name, &h.email].iter().any(|f| f.to_lowercase() == want))
            .collect();
        match hits.as_slice() {
            [one] => Ok(one),
            [] if hosts.is_empty() => Err(CallError::new("not_connected", "no browser is connected: open one that has the abu extension")),
            [] => {
                let asked = match (&self.key, &self.browser, &self.profile) {
                    (Some(k), ..) => format!("key {k}"),
                    (_, b, p) => format!("{}{}", b.as_deref().unwrap_or("any browser"), p.as_ref().map(|p| format!(", profile {p}")).unwrap_or_default()),
                };
                let have: Vec<&str> = hosts.iter().map(|h| h.key.as_str()).collect();
                Err(CallError::new("not_connected", format!("no connected browser matches {asked} (connected: {})", have.join(", "))))
            }
            many => {
                let keys: Vec<&str> = many.iter().map(|h| h.key.as_str()).collect();
                Err(CallError::new("ambiguous", format!("several connections match, pick one: {}", keys.join(", "))))
            }
        }
    }
}

/// One connection to a host. Blocking; events that arrive while waiting for a reply are queued.
pub struct Conn {
    r: BufReader<UnixStream>,
    w: UnixStream,
    next: u64,
    events: VecDeque<Value>,
}

impl Conn {
    pub fn connect(host: &Host, session: &str, client: &str) -> Result<Conn, CallError> {
        let w = UnixStream::connect(&host.socket).map_err(|e| CallError::new("not_connected", format!("can't reach {}: {e}", host.key)))?;
        let r = w.try_clone().map_err(|e| CallError::new("internal", e.to_string()))?;
        w.set_read_timeout(Some(CALL_TIMEOUT)).ok();
        let mut c = Conn { r: BufReader::new(r), w, next: 0, events: VecDeque::new() };
        let hello = c.call("hello", json!({"session": session, "client": client}))?;
        if hello["protocol"] != 1 {
            return Err(CallError::new("bad_protocol", format!("{} speaks protocol {}, not 1", host.key, hello["protocol"])));
        }
        Ok(c)
    }

    /// Sends one request and waits for its reply. A write failure is `applied: "no"`.
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, CallError> {
        self.next += 1;
        let id = self.next;
        if let Err(e) = proto::write_line(&mut self.w, &json!({"id": id, "method": method, "params": params})) {
            let mut err = CallError::new("not_connected", format!("the host went away: {e}"));
            err.applied = Some("no".into());
            return Err(err);
        }
        loop {
            let msg = self.read()?.ok_or_else(|| CallError::new("not_connected", "the host went away"))?;
            if msg.get("event").is_some() {
                self.events.push_back(msg);
            } else if msg["id"].as_u64() == Some(id) {
                if let Some(e) = msg.get("error") {
                    return Err(CallError {
                        code: e["code"].as_str().unwrap_or("internal").into(),
                        message: e["message"].as_str().unwrap_or("").into(),
                        applied: e["applied"].as_str().map(Into::into),
                        data: e.get("data").cloned(),
                    });
                }
                return Ok(msg["result"].clone());
            }
        }
    }

    /// The next event; Ok(None) when none arrived within `timeout`.
    pub fn next_event(&mut self, timeout: Duration) -> Result<Option<Value>, CallError> {
        if let Some(e) = self.events.pop_front() {
            return Ok(Some(e));
        }
        self.w.set_read_timeout(Some(timeout)).ok();
        let got = loop {
            match self.read() {
                Ok(Some(m)) if m.get("event").is_some() => break Ok(Some(m)),
                Ok(Some(_)) => {}
                Ok(None) => break Err(CallError::new("not_connected", "the host went away")),
                Err(e) if e.code == "timeout" => break Ok(None),
                Err(e) => break Err(e),
            }
        };
        self.w.set_read_timeout(Some(CALL_TIMEOUT)).ok();
        got
    }

    fn read(&mut self) -> Result<Option<Value>, CallError> {
        proto::read_line(&mut self.r, proto::MAX_MESSAGE).map_err(|e| match e.kind() {
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => {
                let mut err = CallError::new("timeout", "the host didn't answer in time");
                err.applied = Some("unknown".into());
                err
            }
            _ => CallError::new("not_connected", format!("the host went away: {e}")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(key: &str, browser: &str, dir: &str, name: &str, email: &str) -> Host {
        Host {
            key: key.into(),
            browser: browser.into(),
            browser_name: browser.into(),
            user_data_dir: String::new(),
            profile_dir: dir.into(),
            profile_name: name.into(),
            email: email.into(),
            socket: PathBuf::new(),
        }
    }

    fn hosts() -> Vec<Host> {
        vec![
            host("brave@1.default", "brave", "Default", "Person 1", "a@x.com"),
            host("brave@1.profile-2", "brave", "Profile 2", "Work", "w@x.com"),
            host("chrome@2.default", "chrome", "Default", "Me", ""),
        ]
    }

    fn t(b: Option<&str>, p: Option<&str>) -> Target {
        Target { key: None, browser: b.map(Into::into), profile: p.map(Into::into) }
    }

    #[test]
    fn selection() {
        let h = hosts();
        assert_eq!(t(Some("Chrome"), None).find(&h).unwrap().key, "chrome@2.default");
        assert_eq!(t(Some("brave"), Some("WORK")).find(&h).unwrap().key, "brave@1.profile-2");
        assert_eq!(t(None, Some("W@X.com")).find(&h).unwrap().key, "brave@1.profile-2");
        assert_eq!(Target { key: Some("brave@1.default".into()), ..Target::default() }.find(&h).unwrap().profile_name, "Person 1");
        let e = t(Some("brave"), None).find(&h).unwrap_err();
        assert_eq!(e.code, "ambiguous");
        assert!(e.message.contains("brave@1.default") && e.message.contains("brave@1.profile-2"));
        let e = t(Some("edge"), Some("Work")).find(&h).unwrap_err();
        assert!(e.message.contains("edge, profile Work"));
        assert_eq!(t(None, None).find(&[]).unwrap_err().code, "not_connected");
    }

    #[test]
    fn specs() {
        let h = hosts();
        assert_eq!(Target::parse("chrome@2.default", &h).key.as_deref(), Some("chrome@2.default"));
        assert_eq!(Target::parse("brave:Work", &h), t(Some("brave"), Some("Work")));
        assert_eq!(Target::parse("brave", &h), t(Some("brave"), None));
    }
}
