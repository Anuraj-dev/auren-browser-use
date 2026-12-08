# Architecture

auren-browser-use lets Auren and the team's agents drive the user's real, logged-in Chromium browsers. Two
pieces: an MV3 extension that does the page work, and one Rust binary, `abu`, that connects it to local
clients.

```
 browser profile (Brave "Work")                 abu host  (one per profile, started by the browser)
 ┌───────────────────────────────┐  native msg  ┌────────────────────────────────────────────┐
 │ extension service worker      │◄────────────►│ identity probe → names its socket          │
 │  tabs/ownership · debugger    │   (stdio)    │ $XDG_RUNTIME_DIR/abu/brave.work.sock (0600)│
 │  snapshot/diff · input · events│             │ relays requests, fans out events           │
 │  (CDP via chrome.debugger)    │              └───────────────▲────────────────────────────┘
 └───────────────────────────────┘                              │ NDJSON over Unix socket
                                       ┌────────────────────────┼────────────────────┐
                                    abu CLI              abu mcp (stdio)      Python client (Auren)
```

## Components

### Extension (`extension/`, TypeScript, MV3, esbuild)

One service worker plus one page script. No UI.

- **host link**: `chrome.runtime.connectNative("dev.auren.abu")` at startup; reconnects with backoff (1 s →
  60 s) when the host goes away. An attached debugger pins the service worker; for idle time the host sends a
  heartbeat every 20 s and a 30 s `chrome.alarms` alarm reconnects if the worker was stopped anyway.
- **identity**: answers the host's probe by writing the nonce to `chrome.storage.local` (see Identity) and
  reports its version, its windows and, if granted, `chrome.identity.getProfileUserInfo` email.
- **tabs**: lists every tab in every window (normal, app, popup) with window type. Keeps the ownership record
  (below) in `chrome.storage.session`, so it survives service-worker restarts and dies with the browser.
- **debugger**: attaches on demand (any page work: snapshots, input, screenshots, dialogs, uploads), turns on focus emulation
  so a background tab acts focused, and detaches on `turn.end` or after 30 s idle, so the "started debugging"
  bar doesn't linger.
- **page model**: builds snapshots from CDP `Accessibility.getFullAXTree` (Blink's own roles and names, shadow
  DOM included, nothing left in the page), keeps refs, computes diffs, aims clicks and does read-back checks.
  Results are small; the page itself never leaves the browser unless a client asks for text or a screenshot.
- **events**: `chrome.webNavigation` (navigation, load), `chrome.downloads` (finished, failed), CDP
  `Page.javascriptDialogOpening` and `Page.fileChooserOpened` while attached. Sent to the host as they happen.
- **policy**: the allow/block site lists the host sends; every page action checks the tab's top-level URL
  first.

### `abu` (Rust, one binary, no async runtime)

Plain threads and blocking I/O: the work is a handful of sockets and one stdio pipe, and it builds fast on a
2-core laptop.

| Command | Role |
|---|---|
| `abu host` | Native messaging host. Chrome starts the manifest's `path` with the caller origin as the only argument, so a first argument of `chrome-extension://…` also means host mode. |
| `abu <cli command>` | One request (or an event stream) against a chosen connection; JSON or text output. |
| `abu mcp` | MCP server on stdio for agents; a thin layer over the same client. |
| `abu` | The TUI: setup, then live status/doctor. |

Modules (each with a small interface):

- `proto`: message types; native-messaging framing (u32 little-endian length + JSON); NDJSON for sockets.
- `identity`: browser kinds (exe paths, default data folders, manifest folders, Linux and macOS), profile
  lookup in `Local State`, the nonce scan. Shared by `host` (who am I) and the TUI (what's installed).
- `host`: reads stdin frames, owns the socket, maps client request ids to extension ids, fans out events.
- `client`: discovery (reads the `*.json` sidecars) and a blocking request/response + event connection.
  Used by the CLI, MCP and TUI.
- `cli`, `mcp`, `tui`: front ends over `client`.
- `setup`: writes native messaging manifests and unpacks the embedded extension.
- `config`: `$XDG_CONFIG_HOME/abu/config.toml` (site lists, idle detach time).

### Python client (`python/abu_client.py`)

One stdlib-only module: discovery, `Connection.call(method, **params)`, an event iterator, and thin helpers
for the common calls. Auren imports it directly; no subprocess per command.

## Identity

The host finds out exactly which browser and profile it serves, once, at startup:

1. **Browser**: its parent process is the browser's main process. `/proc/<ppid>/exe` names the browser
   (`/opt/brave.com/brave/brave` → Brave); its cmdline's `--user-data-dir`, or else that browser's default data
   folder, is the user-data-dir. (macOS: `proc_pidpath` and `KERN_PROCARGS2`.)
2. **Profile**: the host sends a random 128-bit nonce; the extension writes it to `chrome.storage.local`; the
   host searches `<user-data-dir>/*/Local Extension Settings/<extension id>/` for it. Exactly one folder
   holds it. (Experiment E1: found within 3 ms.) No match, or more than one, is an error the status screen
   shows, never a guess.
3. **Names**: `Local State` → `profile.info_cache[<folder>]` gives the profile's name and account email
   (`user_name`); the extension's `getProfileUserInfo` email, if granted, wins.

The result names the socket: `$XDG_RUNTIME_DIR/abu/<browser>.<profile-folder>.sock` (slugged:
`brave.profile-2.sock`). A browser running with a non-default `--user-data-dir` gets `@<8 hex of the path>`
after the browser key, so a throwaway Chromium never shadows the user's. Next to it, `<same>.json` holds the
identity, pid and start time, so discovery is a directory read, not a round of probes.

## Tabs and ownership

- Every tab in every window type is visible to `tabs.list`; tab groups are never used.
- A session (a name a client gives, e.g. `auren`) **owns** the tabs it opened and **claims** user tabs it was
  told to work in. The record: `tabId → {session, how: "opened" | "claimed"}`.
- Page actions need the tab to be owned or claimed by the caller's session. `tabs.close` closes only tabs
  the session opened. A claimed tab is released, never closed. `tabs.release` hands an opened tab to the user:
  from then on it's theirs.
- New tabs open in the background (`active: false`) in the last-focused normal window: no window is raised,
  no focus moves. Real input, screenshots and the AX tree all work in background tabs and app windows (E2).

## Page model: snapshot, refs, diff

- `page.snapshot` returns a compact text tree built from `Accessibility.getFullAXTree`: role, accessible name,
  value and state, one line per node, with a ref on every interactive element (`[ref=e12]`). A small extra pass
  adds clickable elements the AX tree misses (`cursor: pointer`, `onclick`). `interactive: true` gives only the
  interactive elements and the headings above them.
- **Refs are stable** (the algorithm agent-browser, DevTools MCP and Playwright converge on, see
  research/prior-art.md): a ref is minted per `(frame, loaderId, backendNodeId)` from a per-tab counter that
  never resets, so an element keeps its ref across snapshots for as long as its document lives. A new
  `loaderId` (navigation) drops that document's refs. If an element's role or name changed since its ref was
  issued, it gets a new ref, so a ref never silently means something else. A ref whose node is gone is an
  error (`stale_ref`), never a best guess: Auren's confirmations rely on "the same element".
- **Frames**: same-process frames are read by `frameId`; cross-site frames (OOPIFs) through their own
  debugger sessions (`Target.setAutoAttach`, flattened). Their nodes appear under the iframe's line.
- **Diff**: the extension keeps the last snapshot per tab; every action returns a line diff against it, or a
  full snapshot when the document changed. Durable refs keep unchanged lines identical, so diffs stay small.
- **Read-back checks**: `type` reads the field (value, or text for rich editors) after inserting and says
  whether it holds what was asked; `click` reports whether the press reached the element (hit test at the
  point, then a watch on the trusted events there, Auren's technique); `select` reads the selection back;
  `navigate` reports the final URL.

## Input

Real input through `chrome.debugger`: `Input.dispatchMouseEvent`, `Input.dispatchKeyEvent`,
`Input.insertText`. The click point is the centre of the element's visible part (`DOM.getContentQuads`, in
top-level viewport coordinates), checked with `DOM.getNodeForLocation` to land on the element or inside it. Covered or
off-screen elements are scrolled into view first; still covered is an error, not a script click (the client
may ask for `strategy: "script"` explicitly).

## Events

Pushed to every socket connection of the session that owns or claimed the tab (downloads to all):
`page.loaded`, `page.navigated`, `download.finished`, `download.failed`, `dialog.opened`,
`filechooser.opened`, `tab.closed`, `connection.lost`. See protocol.md.

## Safety

- The socket folder is `$XDG_RUNTIME_DIR/abu` (mode 0700), each socket 0600, and the host checks the peer's
  uid (`SO_PEERCRED`) on accept. No TCP listener anywhere; MCP is stdio only. macOS: `$TMPDIR/abu`.
- Site lists in `config.toml`: `block` always wins; a non-empty `allow` means only those sites. Checked by the
  host for URLs it is asked to open, and by the extension before any page action, against the tab's current URL.
- Page-derived strings (text, names, titles, URLs, dialog messages) are untrusted. The protocol marks results
  that carry them (`"untrusted": true`); the MCP server wraps them in `<untrusted source="web page">` before an
  agent sees them; the Python client leaves wrapping to Auren, which already does it.
- Never closes a tab it didn't open; never kills a browser.

## File uploads

`DOM.setFileInputFiles` with local paths is refused ("Not allowed") unless the user turns on **Allow access to
file URLs** for the extension (docs/research/chromium-platform.md §4). Setup asks for it, the extension reports
`chrome.extension.isAllowedFileSchemeAccess()` in its status, and the doctor screen says when it's off.
`files.set` fails with a clear error then; there's no in-page fallback in Phase 1.

## Setup

`abu` (TUI) or `abu setup <browser>`:
1. detects installed Chromium browsers and their profiles;
2. writes the native messaging manifest into each chosen browser's `NativeMessagingHosts` folder, pointing at
   this binary, with the extension's fixed ID in `allowed_origins`;
3. unpacks the extension (embedded in the binary) to `$XDG_DATA_HOME/abu/extension/` and walks the user
   through Load unpacked (Developer mode) and "Allow access to file URLs" in that browser; the manifest's `key`
   pins the extension ID;
4. shows live status: connected profiles, and for each browser what's missing and how to fix it.

## macOS

Kept in the design, not built in Phase 1: manifest folders under `~/Library/Application Support/<browser>/`,
socket folder `$TMPDIR/abu`, parent process via `proc_pidpath`/`sysctl(KERN_PROCARGS2)`.
