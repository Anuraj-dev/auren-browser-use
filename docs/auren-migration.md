# Moving Auren from Open Browser Use to abu

How each of Auren's Open Browser Use (OBU) calls maps to abu. Nothing in Auren is changed by Phase 1; this is
the plan for the change. Line numbers refer to Auren as of 2026-12-08.

## What goes away

| Auren today | Why it goes |
|---|---|
| `hands/obu.py` (~700 lines): socket folders, `info` instance ids, LevelDB scans, parent-process guessing, "newest storage wins", `_known` cache | Each host knows its exact browser and profile and publishes it (`<key>.json`). Discovery is `abu_client.connections()`: a directory read. |
| `install_binary()`: pinned OBU release download + SHA-256 | abu is installed with Auren (one binary; the extension is inside it). |
| One `open-browser-use` process per command (`_obu`, `subprocess.run`) | One socket connection per browser profile, kept open (`abu_client.Connection`); thread-safe; events pushed. |
| Tab group "auren" (`name-session`), `finalize-tabs`, `turn-ended` | Sessions are a name in `hello`; ownership lives in the extension, works in app windows; `turn.end` detaches. |
| `Page.bringToFront` before reading or typing (`_front`) | Not needed: abu works in background tabs (focus emulation, screencast keep-alive). Use `tabs.activate` only to *show* the user a tab. |
| `_READ_JS`, `_FIND_JS`, `_AIM_JS`, `_BOX_JS` and `data-auren-*` attributes written into pages | The extension builds the snapshot from the accessibility tree, aims and checks clicks, and reads fields back. Nothing is written into the page. |
| Download folder watching (`_download_snapshot`, `_wait_download`) | `input.click {expect_download: true}` returns the download (with attribution), and `download.finished` events. |

## Connections and choosing a browser

| Auren | abu |
|---|---|
| `obu.connections()` → `Conn(socket, kind, profile, instance, since)` | `abu_client.connections()` → `Host(key, browser, browser_name, profile_dir, profile_name, email, user_data_dir, default_data_dir, pid, socket)` |
| `obu.matches(c, kind, profile)` | `h.browser == kind.key and h.profile_dir == profile.dir` (and `h.default_data_dir`, to ignore throwaway browsers) |
| `obu.choose(name, profile)` | Keep Auren's preference rules (named browser, `browser.profile`, default browser, last-used profile) but run them over `connections()`; `abu_client.find(browser, profile)` covers the simple case. Profile names and account emails are exact, so "my work profile" can match `profile_name` or `email`. |
| `ensure_connected` / `wait_for` (start the browser, poll sockets) | Same idea, simpler: start the browser (or open a window in the profile), then poll `connections()` every 0.5 s for that key. |
| `_NotConnected` (parse error text for "connect"/"socket") | `abu_client.NotConnected` (and `AbuError.code == "not_connected"`). |
| `obu.not_set_up()`, `browser_cli.py` status lines | `abu doctor` (exit code and text), or the same checks through `abu setup`'s logic; the TUI (`abu`) for the user. |
| `browser_setup` tool (download, manifest, Web Store page) | `abu setup <browser>` registers the host and unpacks the extension, then the user loads it once (Developer mode → Load unpacked). Web Store install is Phase 2. |

## Tabs

| Auren | abu |
|---|---|
| `obu(b, "open-tab", "--url", url)` (browser.py:525) | `c.call("tabs.open", url=url)` → `{tab}`; opens in the background, never steals focus. |
| `obu(b, "tabs")` → Auren's session tabs (browser.py:213) | `c.call("tabs.list")["tabs"]`, filtered on `held == {"session": "auren", ...}`. User tabs are listed too (with `held: None`), and `window_type` says `app` for web-app windows. |
| `_opened` set (tabs Auren may close) | The extension's record: `held.how == "opened"`. It survives Auren's restarts, so tabs from before a daemon restart can be closed too. |
| `_cdp(b, t, "Page.close")` + poll `tabs` (browser.py:964) | `c.call("tabs.close", tab=t)`: only opened tabs, checks the tab is gone, `dialog_open` if the page asks to confirm leaving. |
| `browser_close(keep_current=True)` | `tabs.close` for the others, `tabs.release` for the kept one (it's the user's from then on). |
| `obu(b, "turn-ended")` (browser.py:1002) | `c.call("turn.end")`, at the end of every brain turn that used the browser (not only on close), so the "debugging" bar goes. |
| Web apps (Discord, WhatsApp) driven by screen control because `claim-tab` failed in app windows (hands.md, 2026-10-10) | `tabs.list` → the app window's tab → `tabs.claim` → snapshot, click, type as in any tab. The brain's rule "use screen control in web apps" can be dropped. |

## Reading

| Auren | abu |
|---|---|
| `browser_read` → `_READ_JS` (text + numbered items, 150 max, `data-auren-id`) | `page.snapshot {tab, interactive}`: refs like `e12` instead of numbers. Use `interactive: true` for "what can I click"; the full snapshot for reading. Refs stay valid across reads while the element lives, so re-reading no longer renumbers. |
| `MAX_TEXT = 5000` cap | `max_chars` (default 20,000). |
| Identical labels get their row's name (`More actions (Week 3)`) | The tree shows the row around each item; refs disambiguate. |
| `_wait_ready` after clicks and submits | Every action returns an `observation` (a diff, or a full snapshot after navigation) once the page settled; `settled: false` says it didn't. |

## Acting

| Auren | abu |
|---|---|
| `browser_click(target)` → `_FIND_JS` + `_AIM_JS` + `_real_click` (`Input.dispatchMouseEvent`), script-click fallback | `input.click {tab, ref}` → `{delivered, observation}`. No silent script fallback: a covered element is `not_hit`. Clicking by words of a label: find the ref in the snapshot first (the brain picks). |
| `browser_type` → `_type_real` (click, select all, `Input.insertText`, `typed()` check: ok / lines / differs / unchecked), `setValue` fallback | `input.type {tab, ref, text, replace, submit}` → `{check: ok | lines | differs | unchecked}`, the same four outcomes. `submit` presses Enter once, only when the check is `ok` (Auren's rule). |
| `_key(b, t, "Enter")` | `input.press {tab, keys: "Enter", ref}`: with `ref`, only if focus is still in that field. |
| `browser_scroll` (`window.scrollBy`) | `input.scroll {tab, direction}` (real wheel events) → `{moved, observation}`. |
| `expect_download=True` | `input.click {expect_download: true}` → `download: {id, path, state, attribution}`. |

## Confirmations (tools.py:742-890)

Auren pins the element it asks about, then re-checks before acting. abu makes the element identity a ref and
the re-check part of the action itself, run in the tab's queue right before the input is sent.

| Auren | abu |
|---|---|
| `web.label_of(target)` | `page.inspect {tab, ref}["name"]` |
| `web.pin(target)` → `pin:<nonce>` (`data-auren-pin`) | The ref itself: it never moves to another element; if the element goes or its name changes, the ref is `stale_ref`. |
| `web.page()` → `{browser, tab, url, title}` | `Host.key`, `tab`, and `tabs.list` / the snapshot's `url`, `title`. |
| `_same_page(here)` check before the confirmed click | `expect: {url: here_url, name: label}` on the `input.click`. |
| `web.field_of(target)` → `{label, search}` | `page.inspect` → `{name, search, editable}` |
| `web.value_of(field)` + `web.same_box(button, field)` before a Send click (`_sent_by`) | `input.click {ref: button, expect: {field: field_ref, value: text, same_form: true, url: here_url, name: label}}`: all checked atomically right before the press. |
| `_same_chat(here)` (title unchanged) | `expect: {title: here_title}` on the action: the tab's title is exactly this right before the input, and the input is stopped if the page's title changes under it. |
| An error after the click (timeout) | `AbuError.applied`: `"no"` → safe to ask again; `"unknown"`/`"yes"` → never retry automatically: tell the user it may have gone. |

## Safety

| Auren | abu |
|---|---|
| `safety.untrusted(text, "web page")` around tool results | Unchanged: wrap results that say `untrusted: True`. abu's error messages never contain page text, so errors can stay unwrapped, as Auren does now. |
| `RISKY_CLICK` regex on labels | Unchanged, applied to `page.inspect`'s `name`. |
| Password fields | abu never returns their values (`[password]` in snapshots). |
| Site restrictions | New: `~/.config/abu/config.toml` `allow`/`block`; Auren can expose them as settings. |

## Bookmarks, downloads list

Unchanged: `browser_bookmarks` reads the profile's `Bookmarks` file; the profile folder is now exact
(`Host.user_data_dir / Host.profile_dir`). `recent_downloads` can use `downloads.list {since}`.

## Order of work (Phase 2)

1. Add `abu_client.py` to Auren (vendored, or a dependency) and `abu` to the installer.
2. Replace `hands/obu.py` with a ~100-line `hands/abu.py`: connections, choose, ensure_connected, setup.
3. Port `hands/browser.py` tool by tool (read → snapshot, click, type, tabs, close), keeping the tool
   signatures the brain sees; drop the injected scripts.
4. Port the confirmation helpers in `tools.py` to `inspect` + `expect`.
5. Drop the "web apps: use screen control" rule; add claiming app-window tabs to `browser_tabs`/`browser_switch`.
6. Update docs/hands.md and docs/safety.md.
