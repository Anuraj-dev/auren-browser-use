# Experiments

Run in throwaway Chromium 158 profiles (`--user-data-dir` under a scratch folder, HOME and XDG_* overridden,
extension loaded with `--load-extension`). Scripts were throwaway; the results are what count.

## E1: exact profile identity by nonce (2026-12-08, headless)

Setup: an extension with a fixed `key` (so a known ID) connects to a native host at startup. The host sends a
random 128-bit nonce; the extension writes it with `chrome.storage.local.set`; the host scans
`<user-data-dir>/*/Local Extension Settings/<extension id>/*` for the nonce. Run once with
`--profile-directory=Default` and once with `--profile-directory="Profile 2"`, same user-data-dir.

Results:
- The host's argv is `[host path, "chrome-extension://<id>/"]`. Nothing names the profile.
- cwd is the host's own folder. Environment is the browser's (HOME, XDG_*, `CHROME_WRAPPER`,
  `CHROME_DESKTOP=chromium.desktop`, `CHROME_VERSION_EXTRA`).
- The parent process is the browser's main process (`/proc/<ppid>/exe` = `/usr/lib/chromium/chromium`), and its
  cmdline carries `--user-data-dir`. `--profile-directory` there is only the profile the browser was *launched*
  with: every profile's host has the same parent, so it can't tell profiles apart.
- The nonce was in `Default/Local Extension Settings/<id>/000003.log` (and `Profile 2/...` in the second run)
  within 3 ms of the reply. LevelDB appends to its `.log` on every write, so another process sees it at once.
- `chrome.identity.getProfileUserInfo({accountStatus: "ANY"})` returned `{email: "", id: ""}` in a profile with
  no Google sign-in (as expected).
- The custom user-data-dir browser read its native messaging manifest from `<user-data-dir>/NativeMessagingHosts/`,
  so tests never touch the real `~/.config/<browser>/NativeMessagingHosts`.

Conclusion: browser = parent process (exe + `--user-data-dir`, or the browser's default data folder when the flag
is absent); profile = the folder holding the nonce, searched only under that user-data-dir. No guessing, no
"newest storage" heuristic, and a copied profile in another browser can't match (different user-data-dir, and
the nonce is fresh). Name and email come from `Local State` → `profile.info_cache[<folder>]`.

Caveat for tests: `XDG_STATE_HOME` and `XDG_RUNTIME_DIR` leaked through from the real session in E1. Test
harnesses must override every XDG_* variable, `XDG_RUNTIME_DIR` included.

## E2: background tabs and app windows (2026-12-08, headed, Wayland/Hyprland)

Setup: a page with a text input, a button whose click handler writes `event.isTrusted`, and a ticker showing
`document.visibilityState` and `document.hasFocus()`. One tab opened with `chrome.tabs.create({active: false})`
in a normal window; one `--app=<url>` window opened by launching the same user-data-dir a second time (the
running browser takes it over). For each tab: `chrome.debugger.attach`, `Input.dispatchMouseEvent`
(moved/pressed/released) at the button's centre, `focus()` on the input then `Input.insertText`,
`Page.captureScreenshot`, `Emulation.setFocusEmulationEnabled`, `Accessibility.getFullAXTree`, and
`chrome.tabs.group`.

| | background tab, normal window | tab in `--app` window |
|---|---|---|
| `chrome.windows` type | `normal` | `app` |
| click via `Input.dispatchMouseEvent` | lands, `isTrusted: true` | lands, `isTrusted: true` |
| `Input.insertText` after `focus()` | value set | value set |
| `Page.captureScreenshot` | ok, ~110 ms | ok, ~140 ms |
| `Emulation.setFocusEmulationEnabled` | page reports `visible`, `hasFocus() = true` | same |
| `Accessibility.getFullAXTree` | ok | ok |
| `chrome.tabs.group` | ok | **fails: "Grouping is not supported by tabs in this window."** |

No window was focused or raised by any of this. In the first run the background tab reported
`visibilityState = hidden` before focus emulation (in the second, with a different window layout, `visible`):
visibility depends on the window manager's occlusion, so the design turns focus emulation on whenever it attaches.

Conclusion: everything the brief needs works in app windows except tab groups, so ownership is tracked by the
extension in its own records, never by groups. Background work needs no `Page.bringToFront`.
