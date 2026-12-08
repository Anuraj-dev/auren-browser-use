# Protocol

Version 1. Two hops: client ↔ `abu host` over a Unix socket, and `abu host` ↔ extension over native
messaging. Both carry the same JSON objects; the host relays them, adds the caller's session and rewrites ids.

## Transport

**Socket** (`$XDG_RUNTIME_DIR/abu/<name>.sock`, mode 0600, same uid only): newline-delimited JSON, one UTF-8
object per line. A line may be up to 64 MiB (screenshots). Many requests may be in flight on one connection;
responses come back in any order, matched by `id`. Events arrive on the same connection between responses.

**Native messaging** (host stdio): each message is a u32 length (native byte order) followed by that many
bytes of JSON. Chrome caps messages from the host at 1 MiB, so a request over 1 MiB is refused by the host
with `too_large`.

**Discovery**: every live host has `<name>.sock` and `<name>.json` in the socket folder. The JSON is the
`identity` object below plus `pid` and `started` (Unix seconds). A sidecar whose pid is dead is stale and
ignored (the TUI removes it).

## Messages

```json
{"id": 7, "method": "page.snapshot", "params": {"tab": 412, "interactive": true}}
{"id": 7, "result": {"url": "https://…", "title": "…", "snapshot": "…", "untrusted": true}}
{"id": 8, "error": {"code": "stale_ref", "message": "e12 is no longer on the page: take a new snapshot"}}
{"event": "page.loaded", "params": {"tab": 412, "url": "https://…", "title": "…", "untrusted": true}}
```

`id` is a number or string chosen by the client, unique among its requests in flight. `untrusted: true`
marks results and events that carry page-derived text (titles, URLs, names, values, dialog messages); front
ends must keep such text away from instructions.

The first request on a connection must be `hello`. Anything else first gets `no_hello`.

## Errors

| code | meaning |
|---|---|
| `bad_request` | malformed JSON, missing or wrong params |
| `unknown_method` | no such method |
| `no_hello` | `hello` wasn't sent first |
| `too_large` | request over the native messaging limit |
| `not_connected` | the extension went away (the socket closes right after) |
| `no_tab` | the tab doesn't exist (closed) |
| `not_owned` | the tab isn't opened or claimed by this session |
| `not_opened` | `tabs.close` on a tab this session didn't open (claimed tabs are released, never closed) |
| `blocked_site` | the URL or the tab's page is blocked by the site lists |
| `unsupported_page` | the page can't be scripted (`chrome://`, the Web Store, another extension) |
| `stale_ref` | the ref's element is gone, or the ref is from another document |
| `not_hit` | a click's point would land on something else (covered), and no fallback was asked for |
| `dialog_open` | a JavaScript dialog blocks the page: answer it with `dialog.answer` |
| `timeout` | the action didn't finish in time |
| `cdp_error` | Chrome refused a DevTools command (message says which) |
| `internal` | a bug |

## Methods

Every page method takes `tab` (a Chrome tab id) and needs the tab owned or claimed by the session.

### Connection

**`hello`** `{session, client?}` → `{protocol: 1, abu, extension, identity, policy}`
- `session`: the name that owns tabs (e.g. `"auren"`). Several connections may share one.
- `identity`: `{key, browser, browser_name, user_data_dir, default_data_dir, profile_dir, profile_name, email}`.
  `key` is the socket name without `.sock` (`brave.profile-2`). `email` is `""` when unknown.
- `policy`: `{allow: [...], block: [...]}` as the host enforces it.

**`status`** → `{identity, extension, file_access, attached: [tab], sessions: {name: [tab]}}`.
`file_access` is whether "Allow access to file URLs" is on (needed by `files.set`).

**`turn.end`** → `{detached: [tab]}`. Detaches the debugger from the session's tabs (the "started debugging"
bar goes away) and forgets nothing else. Also happens by itself after `idle_detach` seconds (default 30).

### Tabs

**`tabs.list`** → `{tabs: [{tab, window, window_type, active, url, title, owner}], untrusted: true}`
- every tab in every window; `window_type` is `normal`, `app` or `popup`;
- `owner`: `null`, or `{session, how: "opened" | "claimed"}`.

**`tabs.open`** `{url, active?: false, window?: "last" | "new"}` → `{tab, url}`
Opens in the background (`active: false`) of the last-focused normal window unless told otherwise. Owned by the
session as `opened`. Checked against the site lists first.

**`tabs.claim`** `{tab}` → `{tab, url, title, untrusted}`. Marks a user's tab (any window type, app windows
included) as the session's to work in. It stays the user's: it's never closed.

**`tabs.release`** `{tab}` → `{}`. Drops the session's hold. An opened tab released this way is the user's
from then on.

**`tabs.close`** `{tab}` → `{closed: true}`. Only tabs this session opened. Checks the tab is really gone; a
page that asks "Leave site?" gives `dialog_open` and a `dialog.opened` event.

**`tabs.activate`** `{tab}` → `{}`. Makes it the selected tab of its window. Doesn't raise or focus the window.

### Page

**`page.navigate`** `{tab, url}` or `{tab, action: "back" | "forward" | "reload"}` → `{url, title, untrusted}`
after the load settles (or `timeout`).

**`page.snapshot`** `{tab, interactive?: false, max_chars?: 20000}` →
`{url, title, snapshot, refs, truncated, untrusted}`. Also becomes the baseline for the next diff.

Snapshot text, one node per line, indented by depth:

```
- heading "Inbox" [level=1]
- textbox "Search mail" [ref=e3]: invoices
- button "Compose" [ref=e4]
- link "Next page" [ref=e9] → /page/2
- checkbox "Remember me" [ref=e11] [checked]
- iframe [ref=e14]
  - button "Pay" [ref=f2e1]
- text: Showing 1–50 of 1,204
```

`interactive: true` keeps only elements with refs, and the headings above them.

**`page.screenshot`** `{tab, labels?: false, format?: "png" | "jpeg", quality?}` →
`{data (base64), mime, width, height}`. `labels` draws each ref's name on its element first (and removes them
after).

**`page.eval`** `{tab, expression}` → `{value, untrusted: true}`. Runs in the page's main world
(`Runtime.evaluate`, `returnByValue`, `awaitPromise`). For checks the other methods don't cover.

### Input

Every input method returns `{…, diff, untrusted: true}`: `diff` is `{kind: "diff" | "full" | "none", text}`
against the last snapshot of that document (`full`: the document changed, here is a new snapshot).

**`input.click`** `{tab, ref, button?: "left", count?: 1, modifiers?: [], strategy?: "real" | "script"}` or
`{tab, x, y, …}` → `{hit: true, diff}`. Real mouse events at the element's visible centre, after a hit test;
`hit: false` means the press didn't reach it (error `not_hit` unless `strategy: "script"`).

**`input.type`** `{tab, ref, text, replace?: true, submit?: false}` →
`{check: "ok" | "lines" | "differs" | "unchecked", value, diff}`. Focuses the field with a real click,
selects what it holds when `replace`, types with `Input.insertText` (no key events, so a newline never sends),
then reads the field back: `ok` it holds the text; `lines` it holds it with the line breaks joined; `differs`
it holds something else (`value` says what); `unchecked` it couldn't be read (editors in hidden frames).
`submit: true` presses Enter once, and only if `check` is `ok`.

**`input.press`** `{tab, keys}` → `{diff}`. `keys` like `"Enter"`, `"Escape"`, `"Control+A"`, `"Shift+Tab"`.

**`input.scroll`** `{tab, ref?, direction: "down" | "up", amount?: 0.9}` → `{moved: true, diff}`. Scrolls
the page (or the scrollable box around `ref`) by `amount` viewports with mouse-wheel events.

**`input.select`** `{tab, ref, values: [..]}` → `{selected: [..], diff}`. For `<select>`; reads the
selection back.

**`input.hover`** `{tab, ref}` → `{diff}`.

### Files, dialogs, downloads

**`files.set`** `{tab, ref, paths: [..]}` → `{files: [names]}`. Sets an `<input type=file>`'s files
(`DOM.setFileInputFiles`); paths must exist and be readable by the user. Needs "Allow access to file URLs"
for the extension; without it the error is `cdp_error` with a message saying so.

**`dialog.answer`** `{tab, accept, text?}` → `{}`. Answers the open alert/confirm/prompt/beforeunload.

**`downloads.list`** `{since?: unix seconds}` → `{downloads: [{id, url, path, state, bytes, mime, ended}],
untrusted: true}`.

## Events

| event | params |
|---|---|
| `page.navigated` | `{tab, url}`: the top frame committed a new document |
| `page.loaded` | `{tab, url, title}`: the top frame finished loading |
| `tab.closed` | `{tab}` |
| `dialog.opened` | `{tab, type: "alert" \| "confirm" \| "prompt" \| "beforeunload", message, default}` |
| `filechooser.opened` | `{tab, ref, multiple}`: answer with `files.set` (only while the debugger is attached) |
| `download.finished` | `{id, url, path, bytes, mime}` |
| `download.failed` | `{id, url, error}` |

Page events go to the connections of the session that owns or claimed the tab; download events to every
connection. All carry `untrusted: true`.

## Host ↔ extension

The host forwards requests as `{id, method, params, session}` with its own numeric ids, and the extension
answers `{id, result | error}` or sends `{event, params}`. Two methods exist only on this hop:

- `identity.probe {nonce}` → `{version, email}`: writes the nonce to `chrome.storage.local` (see
  architecture.md, Identity).
- `policy.set {allow, block, idle_detach}` → `{}`: sent once after identity, and again if the config changes.
- `ping` → `{}`: the host's 20 s heartbeat, which keeps the service worker from going idle.
