# 0009: The local trust boundary is the user's uid

Date: 2026-12-08. Status: accepted.

**Context.** Any process running as the user can connect to the socket, pick the session name `auren` and
act in its tabs (Codex M0 #12). A stronger boundary (per-client secrets, a separate OS user) costs setup and
still loses to malware that can read the user's files.

**Decision.** abu defends against web pages and against agents misled by page text: a narrow MCP surface,
guarded actions, site lists, upload folders, untrusted marking, no password echo. It does not defend against
code already running as the user. The socket folder must be owned by the user, mode 0700, not a symlink;
sockets are 0600; peers are checked with `SO_PEERCRED`; the extension exposes nothing to pages or other
extensions.

**Consequences.** Documented in architecture.md (Safety). Revisit if abu ever runs on shared machines.
