//! A client of the host socket: discovery of live hosts, selection, and a blocking connection.

use crate::{identity::{private_dir, socket_dir}, proto};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::fmt;
use std::io::{self, BufRead, BufReader};
use std::os::unix::net::UnixStream;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Events kept for a front end that hasn't asked yet; the oldest go first.
const MAX_EVENTS: usize = 256;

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
    /// Page-derived details; front ends must treat them as untrusted. Boxed to keep `Result`s small.
    pub data: Option<Box<Value>>,
}

impl CallError {
    pub fn new(code: &str, message: impl Into<String>) -> CallError {
        CallError { code: code.into(), message: message.into(), applied: None, data: None }
    }
}

impl CallError {
    /// A request that may have acted: never replay it.
    fn unknown(code: &str, message: impl Into<String>) -> CallError {
        CallError { applied: Some("unknown".into()), ..CallError::new(code, message) }
    }

    /// The message, then the details (if any) on the next line.
    pub fn with_data(&self) -> String {
        match &self.data {
            Some(d) => format!("{self}
  data: {d}"),
            None => self.to_string(),
        }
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

/// Connects to the socket and checks that the process on the other end is the one the sidecar names
/// (a reused pid, or a stale socket nobody listens on, fails this).
fn answers(socket: &Path, pid: i32) -> bool {
    let Ok(s) = UnixStream::connect(socket) else { return false };
    peer(&s).is_some_and(|c| c.pid == pid && c.uid == unsafe { libc::getuid() })
}

/// Who is on the other end of a socket.
fn peer(s: &UnixStream) -> Option<libc::ucred> {
    let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe { libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&mut cred as *mut libc::ucred).cast(), &mut len) };
    (rc == 0).then_some(cred)
}

/// Every live host: a sidecar whose socket accepts a connection from the process the sidecar names.
pub fn connections() -> Vec<Host> {
    connections_in(&socket_dir())
}

fn connections_in(dir: &Path) -> Vec<Host> {
    if !private_dir(dir) {
        return vec![]; // someone else could have made it
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let mut sides: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
    sides.sort();
    let mut out = vec![];
    for side in sides {
        let Some(d) = std::fs::read(&side).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { continue };
        let socket = side.with_extension("sock");
        let pid = d["pid"].as_i64().unwrap_or(0) as i32;
        if !alive(pid) || !answers(&socket, pid) {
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
        Conn::connect_within(host, session, client, CALL_TIMEOUT)
    }

    /// Like `connect`, with `timeout` for each read and write (for probes that must not hang).
    pub fn connect_within(host: &Host, session: &str, client: &str, timeout: Duration) -> Result<Conn, CallError> {
        let w = UnixStream::connect(&host.socket).map_err(|e| CallError::new("not_connected", format!("can't reach {}: {e}", host.key)))?;
        if !peer(&w).is_some_and(|c| c.uid == unsafe { libc::getuid() }) {
            return Err(CallError::new("not_connected", format!("{} isn't run by this user: not talking to it", host.key)));
        }
        let r = w.try_clone().map_err(|e| CallError::new("internal", e.to_string()))?;
        w.set_read_timeout(Some(timeout)).ok();
        w.set_write_timeout(Some(timeout)).ok();
        let mut c = Conn { r: BufReader::new(r), w, next: 0, events: VecDeque::new() };
        // An agent's MCP server: when it exits, the host hands its tabs back to the user.
        let release = client == "abu-mcp";
        let hello = c.call("hello", json!({"session": session, "client": client, "release_on_close": release}))?;
        if hello["protocol"] != 1 {
            return Err(CallError::new("bad_protocol", format!("{} speaks protocol {}, not 1", host.key, hello["protocol"])));
        }
        Ok(c)
    }

    /// Sends one request and waits for its reply. `applied` is "no" only when nothing was written.
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, CallError> {
        self.next += 1;
        let id = self.next;
        let mut line = serde_json::to_vec(&json!({"id": id, "method": method, "params": params})).unwrap_or_default();
        line.push(b'\n');
        if let Err((sent, e)) = write_all_counting(&mut self.w, &line) {
            let msg = format!("the host went away: {e}");
            // Only a request of which nothing was written is certainly not acted on.
            return Err(if sent == 0 { CallError { applied: Some("no".into()), ..CallError::new("not_connected", msg) } } else { CallError::unknown("not_connected", msg) });
        }
        loop {
            let msg = self.read()?.ok_or_else(|| CallError::unknown("not_connected", "the host went away"))?;
            if msg.get("event").is_some() {
                self.push_event(msg);
            } else if msg["id"].as_u64() == Some(id) {
                if let Some(e) = msg.get("error") {
                    return Err(CallError {
                        code: e["code"].as_str().unwrap_or("internal").into(),
                        message: e["message"].as_str().unwrap_or("").into(),
                        applied: e["applied"].as_str().map(Into::into),
                        data: e.get("data").cloned().map(Box::new),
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
                Ok(None) => break Err(CallError::unknown("not_connected", "the host went away")),
                Err(e) if e.code == "timeout" => break Ok(None),
                Err(e) => break Err(e),
            }
        };
        self.w.set_read_timeout(Some(CALL_TIMEOUT)).ok();
        got
    }

    fn push_event(&mut self, e: Value) {
        if self.events.len() >= MAX_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(e);
    }

    /// Every event that is pending, without waiting for more.
    pub fn drain_events(&mut self) -> Vec<Value> {
        self.w.set_nonblocking(true).ok();
        // Read only whole lines already buffered, so a half-arrived line is never cut.
        loop {
            if self.r.buffer().contains(&b'\n') {
                match self.read() {
                    Ok(Some(m)) if m.get("event").is_some() => self.push_event(m),
                    Ok(Some(_)) => {}
                    _ => break,
                }
            } else if !self.r.buffer().is_empty() || self.r.fill_buf().map_or(true, <[u8]>::is_empty) {
                break;
            }
        }
        self.w.set_nonblocking(false).ok();
        self.events.drain(..).collect()
    }

    fn read(&mut self) -> Result<Option<Value>, CallError> {
        proto::read_line(&mut self.r, proto::MAX_MESSAGE).map_err(|e| match e.kind() {
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => {
                CallError::unknown("timeout", "the host didn't answer in time")
            }
            _ => CallError::unknown("not_connected", format!("the host went away: {e}")),
        })
    }
}

/// `write_all` that says how many bytes went out before a failure.
fn write_all_counting(w: &mut impl Write, mut buf: &[u8]) -> Result<(), (usize, io::Error)> {
    let total = buf.len();
    while !buf.is_empty() {
        match w.write(buf) {
            Ok(0) => return Err((total - buf.len(), io::ErrorKind::WriteZero.into())),
            Ok(n) => buf = &buf[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err((total - buf.len(), e)),
        }
    }
    w.flush().map_err(|e| (total, e))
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

    #[test]
    fn write_failures_say_how_much_went_out() {
        struct Flaky(usize);
        impl Write for Flaky {
            fn write(&mut self, b: &[u8]) -> io::Result<usize> {
                if self.0 == 0 {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                let n = self.0.min(b.len()).min(3);
                self.0 -= n;
                Ok(n)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        assert_eq!(write_all_counting(&mut Flaky(0), b"abcdef").unwrap_err().0, 0);
        assert_eq!(write_all_counting(&mut Flaky(4), b"abcdef").unwrap_err().0, 4);
        assert!(write_all_counting(&mut Flaky(9), b"abcdef").is_ok());
    }

    #[test]
    fn liveness_needs_the_right_process_on_the_socket() {
        let dir = std::env::temp_dir().join(format!("abu-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        let mut listeners = vec![];
        for (name, pid) in [("good", std::process::id() as i64), ("reused", 1), ("dead", 999_999_999), ("nosock", std::process::id() as i64)] {
            if name != "nosock" {
                listeners.push(std::os::unix::net::UnixListener::bind(dir.join(format!("{name}.sock"))).unwrap());
            }
            std::fs::write(dir.join(format!("{name}.json")), json!({"key": name, "pid": pid}).to_string()).unwrap();
        }
        let keys: Vec<String> = connections_in(&dir).into_iter().map(|h| h.key).collect();
        // The same folder, open to others or reached through a symlink, is not trusted.
        let link = dir.with_extension("link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        let via_link = connections_in(&link).len();
        std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let open = connections_in(&dir).len();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&link);
        assert_eq!(keys, ["good"]);
        assert_eq!((via_link, open), (0, 0));
    }

    #[test]
    fn event_queue_is_bounded() {
        let (a, _b) = UnixStream::pair().unwrap();
        let mut c = Conn { r: BufReader::new(a.try_clone().unwrap()), w: a, next: 0, events: VecDeque::new() };
        for i in 0..MAX_EVENTS + 10 {
            c.push_event(json!({"event": "x", "seq": i}));
        }
        let ev = c.drain_events();
        assert_eq!(ev.len(), MAX_EVENTS);
        assert_eq!(ev[0]["seq"], 10);
    }
}
