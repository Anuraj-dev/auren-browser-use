# Protocol

Version 1. Two hops: client ↔ `abu host` over a Unix socket, and `abu host` ↔ extension over native
messaging. Both carry the same JSON objects; the host relays them, adds the caller's session and rewrites ids.

## Transport

**Socket** (`$XDG_RUNTIME_DIR/abu/<key>.sock`, mode 0600, same uid only): newline-delimited JSON, one UTF-8
object per line. A request line may be at most 1 MiB (a longer one gets `too_large` and the connection is
closed), and it must still fit Chrome's 1 MiB limit once the host has wrapped it for the extension (else
`too_large`, connection kept). `hello` must come within 10 s of connecting. Responses and events up to 64 MiB (screenshots). Up to 32 requests in
flight per connection; responses come back in any order, matched by `id`. Events arrive on the same
connection between responses.

**Native messaging** (host stdio): each message is a u32 length (native byte order) followed by that many
bytes of JSON. Chrome caps messages from the host at 1 MiB.

**Discovery**: every live host has `<key>.sock` and `<key>.json` in the socket folder. The JSON is the
`identity` object below plus `pid`, `instance` (random per host process) and `started` (Unix seconds). A
sidecar whose pid is dead is stale and ignored.

## Messages

```json
{"id": 7, "method": "page.snapshot", "params": {"tab": 412, "interactive": true}}
{"id": 7, "result": {"url": "https://…", "title": "…", "snapshot": "…", "revision": 3, "untrusted": true}}
{"id": 8, "error": {"code": "stale_ref", "message": "the element is no longer on the page: take a new snapshot", "applied": "no"}}
{"event": "page.loaded", "seq": 41, "params": {"tab": 412, "url": "https://…", "title": "…", "untrusted": true}}
```

`id` is a number or string chosen by the client, unique among its requests in flight. `untrusted: true`
marks results and events that carry page-derived text; front ends must keep such text away from
instructions. Error `message`s are abu's own words only; page-derived details, when useful, are in
`error.data` with `untrusted: true`.

Errors from methods that act (`tabs.open`, `tabs.close`, `page.navigate`, `input.*`, `files.set`,
`dialog.answer`) carry `applied`: `"no"` (nothing was sent to the page), `"yes"`, or `"unknown"` (e.g. the
click was sent and then the observation timed out). Never retry automatically unless it's `"no"`.

The first request on a connection must be `hello`. Anything else first gets `no_hello`.

## Errors

| code | meaning |
|---|---|
| `bad_request` | malformed JSON, missing or wrong params |
| `unknown_method` | no such method |
| `no_hello` | `hello` wasn't sent first |
| `too_large` | the request, as forwarded to the extension, is over 1 MiB |
| `busy` | too many requests in flight on this connection |
| `not_connected` | the extension went away (the socket closes right after) |
| `not_ready` | the extension hasn't got its policy yet (retry in a moment) |
| `no_tab` | the tab doesn't exist (closed) |
| `not_held` | the tab isn't held (opened or claimed) by this session |
| `held_by_other` | another session holds the tab |
| `not_opened` | `tabs.close` on a tab `tabs.open` didn't make for this session (claimed tabs, and tabs a page opened, are released, never closed) |
| `blocked_site` | the URL, the tab's page or the element's frame is blocked by the site lists |
| `unsupported_page` | the page can't be acted on (`chrome://`, the Web Store, `file:`, another extension) |
| `stale_ref` | the ref's element is gone, its role or name changed, or the ref is from another document |
| `not_hit` | a click's point lands on something else (covered) |
| `not_focused` | `input.press` with a `ref`: focus isn't in that field |
| `expect_failed` | a guard in `expect` didn't hold; `error.data` says which |
| `dialog_open` | a JavaScript dialog blocks the page: answer it with `dialog.answer` |
| `upload_denied` | a path is outside `upload_dirs`, or file URL access is off |
| `user_cancelled` | the user cancelled debugging in this tab; allowed again after `turn.end` (one without `keep_cancel`) |
| `debugger_busy` | DevTools or another extension is debugging the tab |
| `extension_frame` | another extension has a frame in the page, and Chrome doesn't let abu debug a page while it does (abu retries for ~3 s first; `error.data.detail` has Chrome's words). Password managers show one while a form field has focus; `page.navigate` still works |
| `timeout` | the action didn't finish in time |
| `cdp_error` | Chrome refused a DevTools command |
| `internal` | a bug |

## Methods

Every page and input method takes `tab` (a Chrome tab id) and needs the tab held by the session.

### Connection

**`hello`** `{session, client?}` → `{protocol: 1, abu, extension, identity, policy}`
- `session`: the name that holds tabs (e.g. `"auren"`). Several connections may share one.
- `identity`: `{key, browser, browser_name, user_data_dir, default_data_dir, profile_dir, profile_name, email}`.
  `email` is `""` when unknown.
- `policy`: `{allow: [...], block: [...], upload_dirs: [...], idle_detach}` as enforced.

**`status`** → `{identity, extension, file_access, attached: [tab], sessions: {name: [{tab, how}]}}`.
`file_access`: whether "Allow access to file URLs" is on (uploads need it).

**`turn.end`** `{keep_cancel?: false}` → `{detached: [tab]}`. A barrier: waits for the session's queued and
running actions on its tabs to finish, then detaches the debugger from every tab the session attached in this turn (released tabs
included, unless another session holds the tab now: its attachment is that session's), resets focus
emulation and interception, and clears `user_cancelled`. Detaching goes through each tab's queue, so it never
cuts into another session's action. Requests sent after it start
the next turn. Also happens by itself after `idle_detach` seconds without page work (default 30).

`keep_cancel: true` does everything except clear `user_cancelled`: for a reset at the end of a turn that must
not wipe a Cancel the user pressed a moment before it, when the client hasn't yet handled the
`debugger.detached` event. The Cancel then stays until a `turn.end` without `keep_cancel`. A value that isn't
`true` or `false` is `bad_request`.

### Tabs

**`tabs.list`** → `{tabs: [{tab, window, window_type, active, url, title, held}], untrusted: true}`
- every tab in every window; `window_type` is `normal`, `app` or `popup`;
- `held`: `null`, or `{session, how: "opened" | "claimed"}`. `opened`: made by `tabs.open`. `claimed`: taken
  with `tabs.claim`, or opened by a page in a tab the session holds (`tab.opened`).

**`tabs.open`** `{url, active?: false}` → `{tab, url, title, focus_may_move, loading?, untrusted: true}`. Opens
in the background of the last-focused normal window (or a new unfocused normal window when there's none). Held
as `opened`. Returns once the page has loaded, or after 10 s with `loading: true`.

**`tabs.claim`** `{tab}` → `{tab, url, title, untrusted: true}`. The user's tab (any window type, app windows
included) becomes the session's to work in. It stays the user's: never closed. `held_by_other` if another
session holds it; a no-op if this session already does.

**`tabs.release`** `{tab}` → `{}`. Drops the hold. A released opened tab is the user's from then on.

**`tabs.close`** `{tab}` → `{closed: true}`. Only tabs held as `opened`, the ones `tabs.open` made. Checks the
tab is really gone, for about 2 s. A page that asks "Leave site?" keeps it open: `dialog_open`, `applied:
"unknown"`, after those 2 s, with a `dialog.opened` event while abu is attached to the tab. The tab stays held:
`dialog.answer` leaves or stays. Closing again while that dialog is open is refused at once with `dialog_open`
(`applied: "no"`), because Chrome would leave without asking. Once the debugger is detached (after `turn.end`,
or the idle detach, which also comes for a dialog that was already up) abu doesn't know about the dialog: a first
close still says `dialog_open`, with no event, and a second one closes the tab. A page that takes longer than 2 s to close, with no dialog, gets the same error, and
`tab.closed` follows when it does go.

**`tabs.activate`** `{tab}` → `{}`. Selects it in its window. Doesn't raise or focus the window. Offered
over MCP as `activate`: a tab that doesn't draw (its window hidden) can be screenshotted then.

### Page

**`page.navigate`** `{tab, url}` or `{tab, action: "back" | "forward" | "reload"}` →
`{url, title, observation, untrusted: true}`. While another extension's frame keeps the debugger out of the
page (`extension_frame`, nothing sent yet), it navigates through the tabs API instead and returns
`{url, title, observation: null, debugger: false, loading?}` once the page has loaded (up to 30 s): a reload
or another page usually drops that frame.

**`page.snapshot`** `{tab, interactive?: false, max_chars?: 20000, find?, ref?}` →
`{url, title, snapshot, revision, refs, truncated, loading?, found?, untrusted: true}`. `refs` maps each ref
shown to `{role, name}`. Waits up to 10 s for a page that is still loading (its navigation not committed, or
its document not parsed); `loading: true` if it still was. Becomes the session's baseline for diffs, except:
- A snapshot never hands out more refs than a tab keeps (5,000): past that it's `truncated`.
- `find`: only the lines holding this text (any case), each with the row, list item, article, tree item or
  option around it and the lines above it; `found` counts the matches (at most 200). Looks through the
  whole page, whatever `max_chars` says (that cuts what's returned).
- `ref`: only that element and what's inside it.

Both give `revision: null` and leave the baseline as it was; their refs work like any other.

Snapshot text, one node per line, indented by depth; names and values are JSON strings:

```
- heading "Inbox" [level=1]
- textbox "Search mail" [ref=e3]: "invoices"
- textbox "Password" [ref=e4]: [password]
- button "Compose" [ref=e5]
- link "Next page" [ref=e9] → "/page/2"
- checkbox "Remember me" [ref=e11] [checked]
- iframe "https://pay.example" [cross-site, not read]
- clickable "Open thread" [ref=e15]
- text: "Showing 1–50 of 1,204"
```

`clickable` is an element with no role that handles clicks (`cursor: pointer`, `onclick`); a contenteditable
with no role shows as `textbox`. Same-origin links show their path, others the full URL. Named containers
(region, group, dialog, table, grid, list, tree, form, article, tabpanel, landmarks, figure) get a ref too
where they are shown (not in `interactive` snapshots): to drop on, or to scope a snapshot to. Date, time and
colour inputs are one line each (`Date`, `DateTime`, `InputTime`, `ColorWell`) with their value.

**`page.inspect`** `{tab, ref}` → `{role, name, editable, search, value?, form?, untrusted: true}`.
`search`: a search box (Enter only searches). `value` is absent for password fields. `form`: an opaque id of the
element's form or composer box, equal for elements that belong together (the `same_form` rule); absent when
the element has none, including when its form holds more than one text field.

**`page.screenshot`** `{tab, labels?: false, format?: "png" | "jpeg", quality?}` →
`{data (base64), mime, width, height, revision?, labeled?, note?}`. `labels` draws each ref of the session's
last whole-page snapshot on the image (in the extension, never in the page), where its label covers no other
element or label; `labeled` counts them, and `note` says when there's no such snapshot to draw from. The tab is kept drawing
while it's captured; one that doesn't draw within 10 s (a hidden or minimized window) is `timeout`.

**`page.wait`** `{tab, text, gone?: false, seconds?: 10}` → `{met, observation, untrusted: true}`. Waits
until `text` shows in the page as a snapshot would show it (`gone`: until it doesn't), checking every
250 ms, for at most `seconds` (60 at most). `met` says whether it happened; the observation is what changed.
`gone` is met only by a search that looked through the whole page.

**`page.eval`** `{tab, expression}` → `{value, untrusted: true}`. Main world, `returnByValue`,
`awaitPromise`; an exception is `cdp_error` with details in `error.data`. For trusted code only; not offered
over MCP.

### Input

Every input method takes an optional `expect` (all parts optional, checked right before the input is sent):

```json
{"url": "https://…", "title": "Ann", "name": "Send", "field": "e3", "value": "see you at 6", "same_form": true}
```

- `url`: the tab's URL is exactly this.
- `title`: the tab's title is exactly this, compared the way `url` is (case and spaces count): the string
  `tabs.list` and the results' `title` show. A mismatch is `expect_failed` with `error.data` `{guard: "title",
  actual}` (`actual` is the page's title, untrusted). A page without a `<title>` shows its address as the title.
  The page's own title is watched as well: if it changes after the check and before the input (a chat app
  switching to another conversation), the input is stopped (`guard: "changed"`).
- `name`: the target's accessible name is exactly this (needs a `ref`).
- `field` + `value`: the field `field` (a ref in the target's frame) holds exactly this text (a rich textbox is
  compared with whitespace and quotes folded). `value` needs `field`.
- `same_form`: needs a `ref` and `field`. The target and the field share a form or composer box that holds
  exactly one text field, and `field` is that one. A form with two text fields is refused (`expect_failed`,
  `error.data.guard` `same_form`, a message saying so): its button doesn't tell which field it sends. A composer
  box is the largest box around the field with no other text field. Non-text inputs (checkbox, file, button,
  hidden type, ...), disabled or `inert` fields and fields that aren't drawn (`display: none`, `hidden`,
  `visibility: hidden`) don't count, nor does a text field outside the box (a search box elsewhere on the page).

A part that doesn't hold fails with `expect_failed`, nothing is sent, and `error.data.guard` names it. The
parts are checked again inside the page on every input event the target receives: a change after the check
stops the input (`guard: "changed"`, `applied: "unknown"`).

Every input method returns `{…, observation, untrusted: true}`. An observation is
`{kind: "diff" | "full" | "none", base, revision, text, settled}`: `base` is the baseline revision the diff is
against (`null` for `full`). `diff` text is unified hunks (`@@ -a,n +b,m @@`, 2 lines of context); when the
diff would be longer than the snapshot, it's `full` instead. `none` means nothing changed, or the page
couldn't be observed (a dialog is open, or the page may not be read); `text` is empty then.

**`input.click`** `{tab, ref, button?: "left", count?: 1, modifiers?: [], expect?, expect_download?: false}`
→ `{delivered, download?, observation}`. `delivered`: the press and release reached the element. A press that
none of which reached the element (it moved, as when the browser's debugging bar appears) is aimed and sent
once more, after the guards are checked again.
`expect_download: true` waits up to 60 s for a download that starts during the click and returns
`{id, path, state, attribution}`. `chrome.downloads` doesn't say which tab started a download, so
`attribution` is `"likely"` only when exactly one started in that window and its referrer is the tab's
page, else `"unknown"` (with every candidate in `candidates`). `download` is `null` if none started within
60 s, so such a click can take ~75 s: clients' timeouts must allow for it.
Trusted callers may also pass `{tab, x, y}` (viewport CSS px; offered over MCP only with config.toml
`mcp_coordinates = true`) or `strategy: "script"` (not over MCP).

**`input.type`** `{tab, ref, text, replace?: true, submit?: false, expect?}` →
`{check: "ok" | "lines" | "differs" | "unchecked", value?, observation}`. Focuses the field with a real click
(if that click misses because the field moved, it focuses the field directly: only the keys decide whether
the text landed),
selects what it holds when `replace`, types with `Input.insertText`, then reads the field back: `ok` it holds
the text (with `replace: false` the caret is moved to the end first, and the field must equal what it held
plus the text); `lines` it holds it with line breaks joined; `differs` it
holds something else (`value` says what, except for passwords); `unchecked` it couldn't be read. `submit: true`
presses Enter once in that field, only if `check` is `ok` and the field still holds what was read back: the
read-back fires a `change` event, and the page's handlers (or a debounced one) may rewrite the text, say
`:smile:` into an emoji. The field is read again right before the Enter and in the page at the key itself;
if it holds something else, no Enter is sent and the request fails with `expect_failed` (`applied: "unknown"`:
the text went in).

When a `submit` fails and abu knows the Enter never reached the page (it was refused before the key, or its
key-down was stopped in the page), `error.data.enter` is `"not_pressed"`, whatever the error code. Without that
key, don't assume either way.

Date, time, month, week, colour and range inputs
take their value instead, in the field's own format (`2024-12-31`, `13:45`, `2024-12-31T13:45`, `2024-12`,
`2024-W52`, `#12ab34`, a number): it's set with the native setter and the page gets `input` and `change`,
then read back (`differs` with `value` if the page's handlers changed it); a value the field doesn't take is
`bad_request` (`applied: "no"`); `replace` and `submit` don't apply. `page.inspect` and `expect.value` read
these fields' values too.

**`input.press`** `{tab, keys, ref?, expect?}` → `{observation}`. `keys` like `"Enter"`, `"Escape"`,
`"Control+A"`, `"Shift+Tab"`: one combination per call. With `ref`, the keys go only if focus is in that field
(`not_focused`). An `expect.field` and `expect.value` are checked right before the keys and again in the page
at the key event itself, with or without `ref`: a field that no longer holds the text stops the key
(`expect_failed`).

**`input.scroll`** `{tab, ref?, direction: "down" | "up", amount?: 0.9}` → `{moved, observation}`. Mouse-wheel
events over the page (or over `ref`'s scrollable box), `amount` viewports.

**`input.select`** `{tab, ref, values: [..], expect?}` → `{selected: [..], observation}`. Values match an
option's value or its label; `selected` lists labels; no match is `bad_request` (`applied: "no"`).

**`input.hover`** `{tab, ref}` → `{observation}`.

**`input.drag`** `{tab, ref, to, expect?}` or `{tab, ref, to_x, to_y, expect?}` → `{delivered, html_drag,
observation}`. Presses on `ref`, moves to the drop target in steps and lets go there. An HTML drag the page
starts is caught (`Input.setInterceptDrags`) and dropped with its data (`html_drag: true`); a drag run on
pointer events gets the moves. Both must be on screen together (`not_hit`). `to_x`, `to_y` as for clicks.
Every point the pointer passes must be in a frame the site lists allow. Right before the drop, the guards,
both elements' documents and the target under the drop point are checked again; if one fails nothing is
dropped, the press is let go where it started, and the error says `applied: "unknown"` (the page saw a drag
start).

### Files, dialogs, downloads

**`files.set`** `{tab, ref, paths}` or `{tab, chooser, paths}` → `{files: [names], observation}`. Every path
must resolve inside `upload_dirs`. `chooser` is the id from a `filechooser.opened` event; a chooser that was
already answered or whose document is gone is `stale_ref`.

**`dialog.answer`** `{tab, dialog, accept, text?}` → `{observation}`. `dialog` is the id from
`dialog.opened`; a late answer to a dialog that's gone is `stale_ref`.

**`downloads.list`** `{since?: unix seconds}` → `{downloads: [{id, url, path, state, bytes, mime, ended, danger?,
paused?, note?}], untrusted: true}`: the newest 20 downloads that started while some session held a tab. The
user's other downloads are never reported, here or in events. URLs lose their query, fragment and `data:`
payload. A download still running gets `danger`/`paused` and a `note` when the browser holds it (a download
warning or a save dialog waiting for the user); `input.click`'s `download` gets the same.

## Events

| event | params |
|---|---|
| `page.navigated` | `{tab, url, same_document}`: the top frame committed (`same_document` for history API changes) |
| `page.loaded` | `{tab, url, title}`: the top frame finished loading |
| `tab.opened` | `{tab, opener, url}`: a page in a held tab opened this one; now held as `claimed`: usable, never closed ([decision 0010](decisions/0010-page-opened-tabs-are-claimed.md)) |
| `tab.closed` | `{tab}` |
| `dialog.opened` | `{tab, dialog, type: "alert" \| "confirm" \| "prompt" \| "beforeunload", message, default}` |
| `filechooser.opened` | `{tab, chooser, multiple}`: answer with `files.set {chooser}` (only while attached) |
| `debugger.detached` | `{tab, reason: "canceled_by_user"}`: the user cancelled debugging (other detaches are re-made, or come with `tab.closed`) |
| `download.finished` | `{id, url, path, bytes, mime}` |
| `download.failed` | `{id, url, error}` |

Every event has `seq`, increasing per host. Page and tab events go to connections of the session holding
the tab; download events (only for downloads that started while a session held a tab) to every connection. All carry `untrusted: true` where they hold page text.

## Host ↔ extension

The host forwards requests as `{id, method, params, session}` with its own numeric ids, and the extension
answers `{id, result | error}` or sends `{event, params, session?}`. The host adds `seq`, strips `session` and
delivers the event to that session's connections; an event without `session` is delivered to everyone only
if it is a `download.*` event, and dropped otherwise. Methods only on this hop (a client sending one gets
`unknown_method`):

- `identity.probe {nonce}` → `{version, email}`: writes the nonce to `chrome.storage.local`.
- `policy.set {allow, block, upload_dirs, idle_detach}` → `{}`: sent after identity, before any client
  request is forwarded.
- `ping` → `{}`: the host's 20 s heartbeat, which keeps the service worker from going idle. Doesn't count as
  page work.
