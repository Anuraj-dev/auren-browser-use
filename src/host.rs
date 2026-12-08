//! `abu host`: the native messaging host. One per browser profile, started by the extension.
//!
//! It learns which browser and profile it serves (identity), takes that identity's lock and socket, sends
//! the extension its policy, then relays: client requests to the extension with its own ids and the
//! client's session, responses back to the client that asked, and events to the session's connections.
//! It exits when the extension's port closes (stdin EOF).

use crate::config::{self, Config};
use crate::identity::{self, Browser, Identity};
use crate::proto;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::io::{self, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_CLIENTS: usize = 16;
const MAX_IN_FLIGHT: usize = 32;
const CLIENT_QUEUE: usize = 256;
const HEARTBEAT: Duration = Duration::from_secs(20);
const LOCK_WAIT: Duration = Duration::from_secs(3);
const PROBE_TRIES: usize = 3;

/// Methods whose errors must say whether they may have acted (protocol.md, Messages).
const ACTING: &[&str] = &["tabs.open", "tabs.close", "page.navigate", "files.set", "dialog.answer"];

struct Client {
    session: String,
    tx: SyncSender<Value>,
    stream: UnixStream,
}

struct Pending {
    client: u64,
    id: Value,
    method: String,
    in_flight: Arc<AtomicUsize>,
}

struct Host {
    out: Mutex<io::Stdout>,
    pending: Mutex<HashMap<u64, Pending>>,
    clients: Mutex<HashMap<u64, Client>>,
    next_id: AtomicU64,
    seq: AtomicU64,
    identity: Identity,
    config: Config,
    extension: String,
}

impl Host {
    fn id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    fn to_extension(&self, v: &Value) -> io::Result<()> {
        proto::write_frame(&mut *self.out.lock().unwrap(), v)
    }

    fn policy(&self) -> Value {
        let c = &self.config;
        json!({"allow": c.allow, "block": c.block, "upload_dirs": c.upload_dirs, "idle_detach": c.idle_detach})
    }

    /// Sends to one client; a client that can't keep up is disconnected (it must resync).
    fn send(&self, client: u64, v: Value) {
        let mut clients = self.clients.lock().unwrap();
        let full = match clients.get(&client) {
            Some(c) => matches!(c.tx.try_send(v), Err(TrySendError::Full(_))),
            None => false,
        };
        if full {
            if let Some(c) = clients.remove(&client) {
                let _ = c.stream.shutdown(std::net::Shutdown::Both);
            }
        }
    }

    /// A message from the extension: a response to route back, or an event to fan out.
    fn from_extension(&self, mut msg: Value) {
        if let Some(id) = msg.get("id").and_then(Value::as_u64) {
            let Some(p) = self.pending.lock().unwrap().remove(&id) else { return };      // a ping's answer
            p.in_flight.fetch_sub(1, Ordering::Relaxed);
            msg["id"] = p.id;
            if p.method == "status" {
                if let Some(r) = msg.get_mut("result").and_then(Value::as_object_mut) {
                    r.insert("identity".into(), json!(self.identity));
                }
            }
            self.send(p.client, msg);
        } else if msg.get("event").is_some() {
            msg["seq"] = json!(self.seq.fetch_add(1, Ordering::Relaxed) + 1);
            let session = msg.as_object_mut().and_then(|m| m.remove("session"));
            let targets: Vec<u64> = self
                .clients
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, c)| session.as_ref().is_none_or(|s| s.as_str() == Some(c.session.as_str())))
                .map(|(k, _)| *k)
                .collect();
            for t in targets {
                self.send(t, msg.clone());
            }
        }
    }

    /// A request from a client that has said hello. Returns an immediate reply, or None once forwarded.
    fn request(&self, client: u64, session: &str, in_flight: &Arc<AtomicUsize>, req: &Value) -> Option<Value> {
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let method = req.get("method").and_then(Value::as_str).unwrap_or_default();
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
        let refuse = |code: &str, message: &str| {
            let mut e = proto::error(&id, code, message);
            if ACTING.contains(&method) || method.starts_with("input.") {
                e["error"]["applied"] = json!("no");
            }
            Some(e)
        };
        if method == "hello" {
            return refuse("bad_request", "hello was already sent on this connection");
        }
        if !params.is_object() {
            return refuse("bad_request", "params must be an object");
        }
        if matches!(method, "tabs.open" | "page.navigate") {
            if let Some(url) = params.get("url").and_then(Value::as_str) {
                if !config::allows(&self.config, url) {
                    return refuse("blocked_site", "that site is blocked by the site lists, or isn't http(s)");
                }
            }
        }
        let mut params = params;
        if method == "files.set" {
            match upload_paths(&self.config, &params) {
                Ok(paths) => params["paths"] = json!(paths),
                Err(m) => return refuse("upload_denied", &m),
            }
        }
        if in_flight.load(Ordering::Relaxed) >= MAX_IN_FLIGHT {
            return refuse("busy", "too many requests in flight on this connection");
        }
        let ext_id = self.id();
        let envelope = json!({"id": ext_id, "method": method, "params": params, "session": session});
        if serde_json::to_vec(&envelope).map_or(true, |b| b.len() > proto::MAX_TO_BROWSER) {
            return refuse("too_large", "the request is over the browser's 1 MiB message limit");
        }
        in_flight.fetch_add(1, Ordering::Relaxed);
        self.pending.lock().unwrap().insert(
            ext_id,
            Pending { client, id: id.clone(), method: method.into(), in_flight: in_flight.clone() },
        );
        if self.to_extension(&envelope).is_err() {
            self.pending.lock().unwrap().remove(&ext_id);
            in_flight.fetch_sub(1, Ordering::Relaxed);
            return refuse("not_connected", "the extension is gone");
        }
        None
    }

    fn hello(&self, req: &Value) -> Result<(String, Value), Value> {
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        if req.get("method").and_then(Value::as_str) != Some("hello") {
            return Err(proto::error(&id, "no_hello", "send hello first"));
        }
        let session = req.pointer("/params/session").and_then(Value::as_str).unwrap_or_default();
        if session.is_empty() || session.len() > 64 || session.chars().any(char::is_control) {
            return Err(proto::error(&id, "bad_request", "hello needs a session name (1-64 characters)"));
        }
        let result = json!({
            "protocol": 1,
            "abu": env!("CARGO_PKG_VERSION"),
            "extension": self.extension,
            "identity": self.identity,
            "policy": self.policy(),
        });
        Ok((session.to_owned(), json!({"id": id, "result": result})))
    }
}

/// The files to upload, resolved (symlinks followed) and each inside one of `upload_dirs`.
fn upload_paths(c: &Config, params: &Value) -> Result<Vec<String>, String> {
    let paths = params.get("paths").and_then(Value::as_array).filter(|p| !p.is_empty());
    let paths = paths.ok_or("files.set needs paths: a list of files")?;
    if c.upload_dirs.is_empty() {
        return Err("uploads are off: name the folders they may come from in upload_dirs (config.toml)".into());
    }
    paths
        .iter()
        .map(|p| {
            let p = p.as_str().ok_or("paths must be strings")?;
            let real = fs::canonicalize(p).map_err(|_| "a file to upload doesn't exist".to_owned())?;
            if !real.is_file() {
                return Err("only files can be uploaded".into());
            }
            if !c.upload_dirs.iter().any(|d| real.starts_with(d)) {
                return Err("a file to upload isn't inside the folders in upload_dirs".into());
            }
            Ok(real.to_string_lossy().into_owned())
        })
        .collect()
}

/// Runs the host until the extension goes away.
pub fn run() -> Result<(), String> {
    unsafe { libc::umask(0o077) };
    let config = config::load()?;
    let browser = which_browser()?;
    let mut stdin = BufReader::new(io::stdin());
    let mut out = io::stdout();
    let mut next = 1u64;

    let (profile, version, email) = probe(&browser, &mut stdin, &mut out, &mut next)?;
    let identity = Identity::new(&browser, &profile, &email);

    let dir = socket_dir()?;
    let lock = lock(&dir.join(format!("{}.lock", identity.key)))?;
    let sock_path = dir.join(format!("{}.sock", identity.key));
    let _ = fs::remove_file(&sock_path); // under the lock: a leftover from a host that died
    let listener = UnixListener::bind(&sock_path).map_err(|e| format!("can't listen on {}: {e}", sock_path.display()))?;
    fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    let sock_ino = fs::metadata(&sock_path).map_err(|e| e.to_string())?.ino();
    let instance = random_hex(8);
    let side_path = dir.join(format!("{}.json", identity.key));
    write_sidecar(&side_path, &identity, &instance)?;

    let host = Arc::new(Host {
        out: Mutex::new(out),
        pending: Mutex::new(HashMap::new()),
        clients: Mutex::new(HashMap::new()),
        next_id: AtomicU64::new(next),
        seq: AtomicU64::new(0),
        identity,
        config,
        extension: version,
    });
    let policy = host.policy();
    call(&host, &mut stdin, "policy.set", policy)?;

    {
        let host = host.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(HEARTBEAT);
            let ping = json!({"id": host.id(), "method": "ping", "params": {}});
            if host.to_extension(&ping).is_err() {
                return;
            }
        });
    }
    {
        let host = host.clone();
        std::thread::spawn(move || accept(host, listener));
    }

    let result = loop {
        match proto::read_frame(&mut stdin) {
            Ok(Some(msg)) => host.from_extension(msg),
            Ok(None) => break Ok(()),
            Err(e) => break Err(format!("bad message from the extension: {e}")),
        }
    };
    cleanup(&sock_path, sock_ino, &side_path, &instance);
    drop(lock);
    result
}

/// The browser that started us. `ABU_HOST_BROWSER=<kind>:<user-data-dir>` stands in for the parent process
/// in tests (the test harness is the "browser").
fn which_browser() -> Result<Browser, String> {
    if let Ok(v) = std::env::var("ABU_HOST_BROWSER") {
        let (k, udd) = v.split_once(':').ok_or("ABU_HOST_BROWSER is <kind>:<user-data-dir>")?;
        let kind = identity::kind(k).ok_or_else(|| format!("unknown browser kind {k}"))?;
        return Ok(identity::browser_with(kind, Some(udd), std::process::id()));
    }
    identity::browser_above(std::process::id())
}

/// One request to the extension during startup, before the relay runs: waits for its answer.
fn call(host: &Host, stdin: &mut impl Read, method: &str, params: Value) -> Result<Value, String> {
    let id = host.id();
    host.to_extension(&json!({"id": id, "method": method, "params": params})).map_err(|e| e.to_string())?;
    await_answer(stdin, id, method)
}

fn await_answer(stdin: &mut impl Read, id: u64, method: &str) -> Result<Value, String> {
    loop {
        let msg = proto::read_frame(stdin)
            .map_err(|e| format!("bad message from the extension: {e}"))?
            .ok_or("the extension went away during startup")?;
        if msg.get("id").and_then(Value::as_u64) != Some(id) {
            continue; // an early event: nobody is listening yet
        }
        if let Some(e) = msg.get("error") {
            return Err(format!("the extension refused {method}: {e}"));
        }
        return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
    }
}

/// Finds our profile: the extension stores a fresh nonce, we look for the one folder holding it. A LevelDB
/// record can be split across a block boundary, so a miss is retried with a new nonce.
fn probe(b: &Browser, stdin: &mut impl Read, out: &mut impl Write, next: &mut u64) -> Result<(String, String, String), String> {
    let mut last = String::new();
    for _ in 0..PROBE_TRIES {
        let nonce = random_hex(16);
        let id = *next;
        *next += 1;
        proto::write_frame(out, &json!({"id": id, "method": "identity.probe", "params": {"nonce": nonce}}))
            .map_err(|e| e.to_string())?;
        let r = await_answer(stdin, id, "identity.probe")?;
        let version = r.get("version").and_then(Value::as_str).unwrap_or_default().to_owned();
        let email = r.get("email").and_then(Value::as_str).unwrap_or_default().to_owned();
        for _ in 0..3 {
            match identity::profile_holding(&b.user_data_dir, &nonce) {
                Ok(p) => return Ok((p, version, email)),
                Err(e) if e.contains("several") => return Err(e),
                Err(e) => last = e,
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }
    Err(last)
}

/// The socket folder: created 0700; refused if it's a symlink or someone else's.
fn socket_dir() -> Result<PathBuf, String> {
    let dir = identity::socket_dir();
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(format!("can't create {}: {e}", dir.display())),
    }
    let m = fs::symlink_metadata(&dir).map_err(|e| e.to_string())?;
    if !m.file_type().is_dir() || m.uid() != unsafe { libc::getuid() } {
        return Err(format!("{} isn't a folder of this user's: refusing to use it", dir.display()));
    }
    if m.mode() & 0o077 != 0 {
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    }
    Ok(dir)
}

/// The identity's exclusive lock, waited for briefly (an old host may still be exiting).
fn lock(path: &Path) -> Result<fs::File, String> {
    let f = fs::OpenOptions::new().create(true).write(true).truncate(false).open(path).map_err(|e| e.to_string())?;
    let start = Instant::now();
    loop {
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(f);
        }
        if start.elapsed() > LOCK_WAIT {
            return Err(format!("another abu host already serves this profile ({})", path.display()));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn write_sidecar(path: &Path, identity: &Identity, instance: &str) -> Result<(), String> {
    let mut v = json!(identity);
    v["pid"] = json!(std::process::id());
    v["instance"] = json!(instance);
    v["started"] = json!(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()));
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(&v).unwrap()).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// Removes our socket and sidecar, if they are still ours (a newer host may have replaced them).
fn cleanup(sock: &Path, ino: u64, side: &Path, instance: &str) {
    if fs::metadata(sock).is_ok_and(|m| m.ino() == ino) {
        let _ = fs::remove_file(sock);
    }
    let ours = fs::read(side)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .is_some_and(|v| v["instance"] == instance);
    if ours {
        let _ = fs::remove_file(side);
    }
}

fn accept(host: Arc<Host>, listener: UnixListener) {
    let next = AtomicU64::new(1);
    for stream in listener.incoming().flatten() {
        if peer_uid(&stream) != Some(unsafe { libc::getuid() }) {
            continue;
        }
        if host.clients.lock().unwrap().len() >= MAX_CLIENTS {
            let mut s = stream;
            let _ = proto::write_line(&mut s, &proto::error(&Value::Null, "busy", "too many clients"));
            continue;
        }
        let client = next.fetch_add(1, Ordering::Relaxed);
        let host = host.clone();
        std::thread::spawn(move || serve(host, client, stream));
    }
}

/// One client connection: hello, then requests until it closes.
fn serve(host: Arc<Host>, client: u64, stream: UnixStream) {
    let Ok(read_half) = stream.try_clone() else { return };
    let Ok(mut write_half) = stream.try_clone() else { return };
    let mut reader = BufReader::new(read_half);
    let (tx, rx) = sync_channel::<Value>(CLIENT_QUEUE);
    std::thread::spawn(move || {
        for v in rx {
            if proto::write_line(&mut write_half, &v).is_err() {
                break;
            }
        }
        let _ = write_half.shutdown(std::net::Shutdown::Both);
    });
    let in_flight = Arc::new(AtomicUsize::new(0));
    let mut session: Option<String> = None;
    loop {
        let req = match proto::read_line(&mut reader, proto::MAX_TO_BROWSER) {
            Ok(Some(v)) => v,
            Ok(None) => break,
            Err(e) if e.to_string() == "line too long" => {
                let _ = tx.try_send(proto::error(&Value::Null, "too_large", "the request is over the 1 MiB limit"));
                break;
            }
            Err(e) => {
                let _ = tx.try_send(proto::error(&Value::Null, "bad_request", e.to_string()));
                continue;
            }
        };
        let id_ok = req.get("id").is_some_and(|i| i.is_u64() || i.is_i64() || i.is_string());
        if !id_ok || !req.get("method").is_some_and(Value::is_string) {
            let id = req.get("id").cloned().unwrap_or(Value::Null);
            let _ = tx.try_send(proto::error(&id, "bad_request", "a request needs an id (number or string) and a method"));
            continue;
        }
        let reply = match &session {
            None => match host.hello(&req) {
                Ok((s, reply)) => {
                    let Ok(handle) = stream.try_clone() else { break };
                    host.clients.lock().unwrap().insert(
                        client,
                        Client { session: s.clone(), tx: tx.clone(), stream: handle },
                    );
                    session = Some(s);
                    Some(reply)
                }
                Err(e) => Some(e),
            },
            Some(s) => host.request(client, s, &in_flight, &req),
        };
        if let Some(r) = reply {
            if session.is_some() {
                host.send(client, r);
            } else if tx.try_send(r).is_err() {
                break;
            }
        }
        if session.is_some() && !host.clients.lock().unwrap().contains_key(&client) {
            break; // disconnected for being too slow
        }
    }
    host.clients.lock().unwrap().remove(&client);
}

#[cfg(target_os = "linux")]
fn peer_uid(s: &UnixStream) -> Option<u32> {
    let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let r = unsafe {
        libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut cred).cast(), &mut len)
    };
    (r == 0).then_some(cred.uid)
}

#[cfg(not(target_os = "linux"))]
fn peer_uid(s: &UnixStream) -> Option<u32> {
    let (mut uid, mut gid) = (0, 0);
    (unsafe { libc::getpeereid(s.as_raw_fd(), &mut uid, &mut gid) } == 0).then_some(uid)
}

/// `n` random bytes as hex, from the kernel.
pub fn random_hex(n: usize) -> String {
    let mut buf = vec![0u8; n];
    let ok = fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut buf)).is_ok();
    assert!(ok, "no /dev/urandom");
    buf.iter().map(|b| format!("{b:02x}")).collect()
}
