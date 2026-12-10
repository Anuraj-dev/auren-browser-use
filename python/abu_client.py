"""Python client for abu (auren-browser-use): talks to `abu host` sockets directly. Stdlib only.

    from abu_client import connect, connections
    for c in connections():                      # every live browser profile
        print(c.key, c.browser_name, c.profile_name, c.email)
    b = connect(browser="brave", profile="Work", session="auren")
    tab = b.call("tabs.open", url="https://example.com")["tab"]
    print(b.call("page.snapshot", tab=tab, interactive=True)["snapshot"])

Protocol: docs/protocol.md. Results that carry page text say `untrusted: True`: wrap that text before a
model sees it. A request that may have acted is never retried here (see AbuError.applied).

Input methods take `expect={...}`, checked right before the input goes out (else AbuError expect_failed,
nothing sent): `url` and `title` (both exact), `name`, `field` + `value`, `same_form`. For example
`b.call("input.click", tab=tab, ref=send, expect={"url": here, "title": chat, "field": box, "value": text, "same_form": True})`.

`b.call("turn.end", keep_cancel=True)` ends the turn but leaves a Cancel the user just pressed on the
"started debugging" bar in place (the tab keeps refusing with user_cancelled until a turn.end without it).
"""

from __future__ import annotations

import json
import os
import queue
import socket
import stat
import struct
import threading
from dataclasses import dataclass, field
from pathlib import Path

PROTOCOL = 1
MAX_EVENTS = 256  # events kept for a caller that hasn't asked yet; the oldest go first


class AbuError(Exception):
    """An error reply. `code` is the protocol's code; `applied` is "no", "yes", "unknown" or None (a method
    that doesn't act). Retry only when applied is "no" or None."""

    def __init__(self, code: str, message: str, applied: str | None = None, data=None):
        super().__init__(f"{code}: {message}")
        self.code, self.message, self.applied, self.data = code, message, applied, data


class NotConnected(AbuError):
    """No such host, or it went away."""

    def __init__(self, message: str):
        super().__init__("not_connected", message)


def socket_dir() -> Path:
    run = os.environ.get("XDG_RUNTIME_DIR", "")
    if run.startswith("/"):
        return Path(run) / "abu"
    return Path(os.environ.get("TMPDIR", "/tmp")) / f"abu-{os.getuid()}"


@dataclass(frozen=True)
class Host:
    """A live host, from its sidecar file."""
    key: str
    browser: str
    browser_name: str
    profile_dir: str
    profile_name: str
    email: str
    user_data_dir: str
    default_data_dir: bool
    pid: int
    socket: str

    def label(self) -> str:
        who = f" ({self.email})" if self.email else ""
        return f"{self.browser_name}, {self.profile_name}{who}"


def _alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def _private_dir(folder: Path) -> bool:
    """A real folder (not a symlink) of this user's with no group or other permission bits."""
    try:
        st = os.lstat(folder)
    except OSError:
        return False
    return stat.S_ISDIR(st.st_mode) and st.st_uid == os.getuid() and not st.st_mode & 0o077


def connections() -> list[Host]:
    """Every live host (one per connected browser profile), by key."""
    out = []
    folder = socket_dir()
    if not _private_dir(folder):
        return out  # someone else could have made it
    for side in sorted(folder.glob("*.json")):
        sock = side.with_suffix(".sock")
        try:
            d = json.loads(side.read_text())
        except (OSError, ValueError):
            continue
        if not sock.exists() or not _alive(int(d.get("pid", 0))):
            continue
        out.append(Host(d["key"], d["browser"], d["browser_name"], d["profile_dir"], d["profile_name"],
                        d.get("email", ""), d["user_data_dir"], bool(d["default_data_dir"]), int(d["pid"]), str(sock)))
    return out


def find(browser: str | None = None, profile: str | None = None) -> Host:
    """The one host matching a browser key (brave, chrome, …) and a profile (folder, name or email)."""
    want = (profile or "").casefold()
    hosts = [h for h in connections()
             if (not browser or h.browser == browser.lower())
             and (not want or want in (h.profile_dir.casefold(), h.profile_name.casefold(), h.email.casefold()))]
    if not hosts:
        raise NotConnected(f"no connected browser matches {browser or 'any browser'}"
                           f"{', profile ' + profile if profile else ''}")
    if len(hosts) > 1:
        raise AbuError("ambiguous", "several connected profiles match: " + ", ".join(h.key for h in hosts))
    return hosts[0]


@dataclass
class Connection:
    """One socket connection. Thread-safe: calls from several threads are matched by id."""
    host: Host
    session: str
    hello: dict = field(default_factory=dict)

    def __post_init__(self):
        self._sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            self._sock.connect(self.host.socket)
        except OSError as e:
            raise NotConnected(f"can't reach {self.host.key}: {e}") from None
        _pid, uid, _gid = struct.unpack("3i", self._sock.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, struct.calcsize("3i")))
        if uid != os.getuid():
            self._sock.close()
            raise NotConnected(f"{self.host.key} isn't run by this user: not talking to it")
        self._file = self._sock.makefile("rb")
        self._lock = threading.Lock()
        self._next = 0
        self._waiting: dict[int, queue.Queue] = {}
        self.events: queue.Queue = queue.Queue()
        self.dropped = 0  # events discarded because the queue was full
        self._closed = False
        threading.Thread(target=self._read, daemon=True).start()
        self.hello = self.call("hello", session=self.session, client="abu_client.py")
        if self.hello.get("protocol") != PROTOCOL:
            raise AbuError("bad_protocol", f"host speaks protocol {self.hello.get('protocol')}, not {PROTOCOL}")

    def _read(self) -> None:
        try:
            for line in self._file:
                msg = json.loads(line)
                if "event" in msg:
                    self._push_event(msg)
                    continue
                with self._lock:
                    q = self._waiting.pop(msg.get("id"), None)
                if q:
                    q.put(msg)
        except (OSError, ValueError):
            pass
        self._closed = True
        self._file.close()  # with close(), the last hold on the socket
        with self._lock:
            waiting, self._waiting = self._waiting, {}
        for q in waiting.values():
            q.put(None)
        self.events.put(None)

    def _push_event(self, msg: dict) -> None:
        with self._lock:
            if self.events.qsize() >= MAX_EVENTS:
                try:
                    self.events.get_nowait()
                    self.dropped += 1
                except queue.Empty:
                    pass
            self.events.put(msg)

    def call(self, method: str, timeout: float = 90, **params):
        """Sends one request and returns its result; raises AbuError for an error reply."""
        q: queue.Queue = queue.Queue(1)
        with self._lock:
            if self._closed:
                raise NotConnected(f"{self.host.key} went away")
            self._next += 1
            rid = self._next
            self._waiting[rid] = q
            data = (json.dumps({"id": rid, "method": method, "params": params}) + "\n").encode()
            try:
                self._sock.sendall(data)
            except OSError as e:
                self._waiting.pop(rid, None)
                raise NotConnected(f"{self.host.key} went away: {e}") from None
        try:
            msg = q.get(timeout=timeout)
        except queue.Empty:
            with self._lock:
                self._waiting.pop(rid, None)
            raise AbuError("timeout", f"{method} didn't answer within {timeout:.0f}s", "unknown") from None
        if msg is None:
            raise NotConnected(f"{self.host.key} went away")
        if "error" in msg:
            e = msg["error"]
            raise AbuError(e.get("code", "internal"), e.get("message", ""), e.get("applied"), e.get("data"))
        return msg["result"]

    @property
    def closed(self) -> bool:
        """True once the connection is over (close(), or the host hung up): calls raise NotConnected."""
        return self._closed

    def next_event(self, timeout: float | None = None) -> dict | None:
        """The next pushed event (None when the connection closed); raises queue.Empty on timeout."""
        return self.events.get(timeout=timeout)

    def close(self) -> None:
        """Hangs up; safe to call twice."""
        self._closed = True
        try:
            self._sock.shutdown(socket.SHUT_RDWR)  # the reader's makefile holds the socket open: this ends its read
        except OSError:
            pass
        self._sock.close()

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()


def connect(browser: str | None = None, profile: str | None = None, session: str = "auren",
            key: str | None = None) -> Connection:
    """A connection to one browser profile: by key, or by browser and profile."""
    if key:
        host = next((h for h in connections() if h.key == key), None)
        if host is None:
            raise NotConnected(f"no live host {key}")
    else:
        host = find(browser, profile)
    return Connection(host, session)
