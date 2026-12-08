# 0003: One socket per host, named by identity; no central daemon

Date: 2026-12-08. Status: accepted.

**Context.** Several browsers and profiles connect at once. Options: a central broker daemon all hosts and
clients connect to, or each host listening on its own socket.

**Decision.** Each `abu host` listens on `$XDG_RUNTIME_DIR/abu/<browser>.<profile>.sock` with a `.json`
sidecar holding its identity. Clients discover by reading the folder and connect straight to the one they
want. The host relays between its clients and its extension (that is the "broker" role).

**Why.** No extra process to start, supervise or hand over when a browser exits; a host lives exactly as
long as its browser profile. A deterministic name means "Brave, Work profile" is one `connect()`.

**Consequences.** A restarted host replaces the socket (unlink, then bind). Clients holding the old
connection see EOF and reconnect by name.
