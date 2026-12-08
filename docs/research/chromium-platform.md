# Chromium platform facts for auren-browser-use

Research date 2026-12-08. Chromium source was read from `refs/heads/main` on
chromium.googlesource.com (called "src" below, base
`https://chromium.googlesource.com/chromium/src/+/refs/heads/main/`).
Items marked **UNVERIFIED** need our own test. Items marked **(local)** were
observed on this machine by reading files only (no browser was run).

Source key:
- [NM] https://developer.chrome.com/docs/extensions/develop/concepts/native-messaging
- [NM-Edge] https://learn.microsoft.com/en-us/microsoft-edge/extensions/developer-guide/native-messaging
- [SWL] https://developer.chrome.com/docs/extensions/develop/concepts/service-workers/lifecycle
- [DBG] https://developer.chrome.com/docs/extensions/reference/api/debugger
- [LC] src `chrome/browser/extensions/api/messaging/launch_context.cc` and `launch_context_posix.cc`
- [NMPH] src `chrome/browser/extensions/api/messaging/native_message_process_host.cc`
- [PATHS] src `chrome/common/chrome_paths.cc`, `chrome/common/chrome_paths_linux.cc`
- [DBGSRC] src `chrome/browser/extensions/api/debugger/debugger_api.cc`

---

## 1. Native messaging (Linux, macOS)

### 1.1 Host manifest folders

Chromium resolves the manifest as: per-user dir first (only if the
`NativeMessagingUserLevelHosts` policy allows), then the system dir. Lookup is
`<dir>/<host name>.json`, first hit wins. ([LC] `FindManifest`)

- Per-user dir = `<user-data-dir>/NativeMessagingHosts` (`DIR_USER_NATIVE_MESSAGING`
  is `DIR_USER_DATA + "NativeMessagingHosts"`). [PATHS]
- System dir is a fixed path chosen at build time (branding). [PATHS]

| Browser | Linux per-user | macOS per-user |
|---|---|---|
| Google Chrome | `~/.config/google-chrome/NativeMessagingHosts/` | `~/Library/Application Support/Google/Chrome/NativeMessagingHosts/` |
| Chromium | `~/.config/chromium/NativeMessagingHosts/` | `~/Library/Application Support/Chromium/NativeMessagingHosts/` |
| Chrome for Testing | `~/.config/google-chrome-for-testing/NativeMessagingHosts/` (Chrome 146+; earlier it shared Chrome's) | `~/Library/Application Support/Google/ChromeForTesting/NativeMessagingHosts/` |
| Brave | `~/.config/BraveSoftware/Brave-Browser/NativeMessagingHosts/` (local, exists) | `~/Library/Application Support/BraveSoftware/Brave-Browser/NativeMessagingHosts/` (UNVERIFIED, inferred from Brave's user-data-dir) |
| Helium | `~/.config/net.imput.helium/NativeMessagingHosts/` (local, exists; a third-party page claims `~/.config/helium`, which is wrong on this machine) | `~/Library/Application Support/net.imput.helium/NativeMessagingHosts/` (UNVERIFIED; a third-party cleaner lists this dir) |
| Vivaldi | `~/.config/vivaldi/NativeMessagingHosts/` (local, exists) | `~/Library/Application Support/Vivaldi/NativeMessagingHosts/` (UNVERIFIED) |
| Edge | `~/.config/microsoft-edge/NativeMessagingHosts/` ([NM-Edge]) | `~/Library/Application Support/Microsoft Edge/NativeMessagingHosts/` ([NM-Edge]; channels append ` Canary`/` Dev`/` Beta`) |

Channel variants (local): `microsoft-edge-dev`, `vivaldi-snapshot`,
`BraveSoftware/Brave-Browser-Beta`, `-Nightly`, `Brave-Origin`, so the folder is
"user-data-dir of that exact build". Do not hardcode; resolve per detected build.

System-wide (all need root):

| Browser | Linux | macOS |
|---|---|---|
| Chrome | `/etc/opt/chrome/native-messaging-hosts/` | `/Library/Google/Chrome/NativeMessagingHosts/` |
| Chromium (any non-Chrome-branded build, so possibly Brave/Helium/Vivaldi too) | `/etc/chromium/native-messaging-hosts/` | `/Library/Application Support/Chromium/NativeMessagingHosts/` |
| Chrome for Testing | `/etc/opt/chrome_for_testing/native-messaging-hosts/` | `/Library/Google/ChromeForTesting/NativeMessagingHosts/` |
| Edge | `/etc/opt/edge/native-messaging-hosts` ([NM-Edge]) | `/Library/Microsoft/Edge/NativeMessagingHosts/` ([NM-Edge]) |
| Brave, Vivaldi, Helium | **UNVERIFIED** (they may patch the branding path; per-user is safe) | **UNVERIFIED** |

Sources: [NM] (Chrome/Chromium/CfT paths), [PATHS] (confirmed in code),
[NM-Edge], local `ls ~/.config/*/NativeMessagingHosts`.

Manifest rules ([NM], [NM-Edge]): `name` lowercase alnum/`_`/`.`; `path` must be
absolute on Linux/macOS; `type: "stdio"`; `allowed_origins` entries look like
`chrome-extension://<id>/` (trailing slash, no wildcards).

### 1.2 Custom `--user-data-dir`

Verified in code: the per-user dir is derived from `DIR_USER_DATA`, which is the
active user-data-dir (`--user-data-dir` or `$CHROME_USER_DATA_DIR` override the
default, per the comment in [PATHS] `GetDefaultUserDataDirectory`). So a browser
started with a custom `--user-data-dir=X` looks in `X/NativeMessagingHosts/` and
**not** in `~/.config/<browser>/NativeMessagingHosts`; it still falls back to
the system dir. [NM] confirms ("`NativeMessagingHosts/` subdirectory of the user
profile directory"). Also `CHROME_CONFIG_HOME` changes the default base.
Implication: "install" must write into the user-data-dir actually used by each
running browser (find via `/proc/<pid>/cmdline`, see 5.4).

### 1.3 How the host is launched ([LC])

- argv[1] = caller origin, e.g. `chrome-extension://<id>/` (first arg, always).
- `--parent-window=<handle>` is appended **only on Windows** (`#if BUILDFLAG(IS_WIN)`). Not on Linux/macOS.
- Nothing identifies the profile or the user-data-dir in argv by default.
- Exception (new, off by default): if the host manifest has
  `"supports_native_initiated_connections": true` AND feature `kOnConnectNative`
  is enabled (it is `FEATURE_DISABLED_BY_DEFAULT`), argv also gets
  `--reconnect-command=<base64 JSON argv>` containing the browser exe plus
  `--profile-directory=<profile dir name>` and `--user-data-dir=<dir>`, and
  `--connect-id=...`. Not usable on stable today, but watch it: it is exactly
  the "which profile" signal. (src `launch_context.cc` lines ~248-305, `nmhm.cc`,
  `chrome_features.cc`.)
- cwd = directory containing the host binary (`options.current_directory =
  command_line.GetProgram().DirName()`), also in [NM]. If `path` is a symlink
  target elsewhere, cwd is the dir of the path in the manifest.
- Environment: not scrubbed, inherited from the browser process via
  `base::LaunchProcess` default options (so `XDG_RUNTIME_DIR`, `HOME`,
  `WAYLAND_DISPLAY` etc. are whatever the browser has; the code only sets
  `allow_new_privs = true` on Linux). Inheritance is the default behaviour of
  `LaunchOptions`; the exact env clone line was not read -> treat as likely, test.
- stdin/stdout are pipes; stderr is not redirected, so it goes to the browser's stderr.
- The host's parent PID is the browser main process (launched directly from the
  browser process), so `/proc/$PPID/{cmdline,cwd,exe,environ}` is readable by the
  same user. Inferred from code; test.
- macOS: `options.disclaim_responsibility = true` (host is not attributed to Chrome for TCC prompts). [LC]

### 1.4 Message framing and limits

- 32-bit length in native byte order + UTF-8 JSON. [NM]
- Host -> browser: max 1 MiB (`kMaximumNativeMessageSize = 1024*1024`, [NMPH] line 47, enforced at line 320; exceeding closes the port).
- Browser -> host: [NM] currently says **64 MiB**; [NM-Edge] (older copy) says 4 GB. Use 64 MiB as the real ceiling. Source: [NM], [NM-Edge].
- Design: chunk anything > ~1 MiB host->extension (screenshots, DOM dumps), base64 inflates 33%, so cap chunks near 700 KB of raw data.

### 1.5 Lifecycle

- `connectNative` starts one host process and keeps it until the port is destroyed. `sendNativeMessage` spawns a process per message. [NM]
- Host exits -> browser reads EOF/pipe error -> `Close(kNativeHostExited)` -> `port.onDisconnect` fires ("Native host has exited.") ([NMPH] ~line 293).
- Port closed by the extension (or browser exit, or extension reload) -> `NativeMessageProcessHost` destructor runs `base::EnsureProcessTerminated`, which closes the pipes and kills the host if it does not exit soon after ([NMPH] lines 88-101). Browser exit therefore gives the host **stdin EOF**, and a hard kill shortly after if it lingers. The host must exit on stdin EOF and not rely on grace time. The kill delay constant (believed ~2 s) is **UNVERIFIED**.
- With macOS, the terminate call is posted to a blocking pool (comment in [NMPH]).

### 1.6 Flatpak and snap

- Flatpak: native hosts are incompatible with the sandbox by default; workaround is a host-side wrapper through `flatpak-spawn --host` and manifests under `~/.var/app/<app-id>/config/<browser>/NativeMessagingHosts/` (Brave Flatpak example `~/.var/app/com.brave.Browser/config/BraveSoftware/Brave-Browser/NativeMessagingHosts/`). `args` in the manifest reportedly does not work in the sandbox, so `path` must be an executable script. Sources: https://discuss.kde.org/t/workaround-plasma-browser-integration-working-with-brave-chromium-flatpak-on-wayland/44491 , https://community.brave.app/t/what-is-the-path-for-native-messaging-on-linux/616427 .
- Snap Chromium (strict confinement): native messaging is blocked/limited; discussion at https://forum.snapcraft.io/t/native-messaging-support-in-strictly-confined-browser-snaps/26849 . Snap user-data path (`~/snap/chromium/common/chromium`) **UNVERIFIED**.
- Design decision: treat Flatpak/snap as unsupported in v1; detect and print a clear message. Our Omarchy target uses distro packages.

---

## 2. MV3 service worker lifetime

Facts from [SWL]:
- Idle SW stops after 30 s; any event or extension API call resets the timer (Chrome 110+). A single event/API call over 5 min kills it; a `fetch()` response over 30 s kills it.
- Chrome 105: an open `runtime.connectNative` port keeps the SW alive; if the host exits the port closes and the SW dies after its timers.
- Chrome 114: *sending messages* over long-lived ports keeps it alive; merely opening a port no longer resets timers. The page does not say if this applies to native ports. **UNVERIFIED** whether an idle native port alone survives; assume **not**, and make the host send a heartbeat message to the extension every ~20 s (each inbound port message is an event handled by the SW).
- Chrome 116: active WebSocket connections keep it alive.
- Chrome 118: an attached `chrome.debugger` session keeps the SW alive.
- Chrome 120: `chrome.alarms` periods can be as low as 30 s (minimum was 1 min before). Alarm = last-resort wake-up and reconnect trigger.

Debugger keepalive confirmed in source: [DBGSRC] `ExtensionDevToolsClientHost::Attach()` calls
`IncrementServiceWorkerKeepaliveCount(..., kDoesNotTimeout, Activity::DEBUGGER)`.
So while any `chrome.debugger.attach` is live, the SW never idles out.

Design rules:
- Register all listeners synchronously at top level (`runtime.onStartup`, `onInstalled`, `alarms.onAlarm`, `debugger.onEvent`, `onDetach`, `downloads.*`, `webNavigation.*`, `tabs.*`). Listeners added asynchronously miss the event that woke the SW.
- On SW start: `connectNative` immediately; `port.onDisconnect` -> reconnect with backoff (host may have died with the browser SW restart).
- Keep a `chrome.alarms` alarm (30 s) that re-checks the port and re-attaches debuggers.
- All state must be rebuilt after SW restart: persist session/tab map in `chrome.storage.session` (survives SW restarts, not browser restarts) and re-derive debugger attachments with `chrome.debugger.getTargets()` (`attached: true`).
- A new SW instance reconnecting spawns a **new** host process and the old one gets EOF; hosts must tolerate that churn (single-instance via socket path, newest wins).

---

## 3. chrome.debugger

### 3.1 Allowed CDP domains ([DBG])

Allowed (26): Accessibility, Audits, CacheStorage, Console, CSS, Database, Debugger,
DOM, DOMDebugger, DOMSnapshot, Emulation, Fetch, IO, Input, Inspector, Log,
Network, Overlay, Page, Performance, Runtime, Storage, Target, Tracing, WebAudio, WebAuthn.

Blocked therefore: **Browser.\*** (no `Browser.setDownloadBehavior`, no
`Browser.getWindowForTarget`/`setWindowBounds`), SystemInfo, Security, Memory,
IndexedDB, ServiceWorker, Emulation is fine. `Page.captureScreenshot`, `Page.navigate`,
`Page.printToPDF`, `Input.*`, `Runtime.evaluate`, `DOM.*`, `Network.*`, `Fetch.*`
are all in allowed domains. (Per-method blocks inside allowed domains were not
enumerated: **UNVERIFIED**, test the methods we depend on once.)

Restrictions from [DBG] and [DBGSRC]:
- `attach` fails on restricted URLs (`chrome://`, Chrome Web Store, other extensions' pages, policy-blocked hosts) and for `file://` unless the extension has "Allow access to file URLs" enabled. (`kRestrictedError` = "Cannot attach to this target.", `AllowFileAccess` check in [DBGSRC] ~lines 225-245.)
- `Target.attachToTarget` / `Target.autoAttachRelated` for a target that fails the same check returns a CDP error "Not allowed" ([DBGSRC] ~line 849).
- Flat sessions since Chrome 125: `Target.setAutoAttach {flatten:true}` and pass `sessionId` inside `DebuggerSession` to `sendCommand`; events carry `source.sessionId`. Not recursive. [DBG]
- Only one extension per target gets the infobar; DevTools open on the tab detaches the extension debugger (`onDetach` reason `canceled_by_user`). [DBG] (DevTools opening kicking the extension out is documented as the reason text; behaviour in recent Chrome versions with multi-client DevTools **UNVERIFIED**.)
- `MayWriteLocalFiles()` is false for extension clients and `MayReadLocalFiles()` equals the file-access toggle ([DBGSRC] lines 1159-1165). No `Page.setDownloadBehavior` effect on disk, use chrome.downloads (section 4).

### 3.2 The infobar

- Text: "<extension> started debugging this browser". It is a **global** infobar shown in every window of the profile. Only Cancel is offered; Cancel detaches ("canceled_by_user"). [DBG]
- Shown at attach. It is auto-closed 5 s after the last debugging extension session ends (`kAutoCloseDelay = base::Seconds(5)` in `extension_dev_tools_infobar_delegate.h`). If sessions are detached whenever idle, the bar disappears after 5 s; re-attach reshows it.
- Suppression: in [DBGSRC] `Attach()`:
  `suppress_warning = HasSwitch(kSilentDebuggerExtensionAPI) || Manifest::IsPolicyLocation(extension->location())`.
  So `--silent-debugger-extension-api` **exists** (switch name `silent-debugger-extension-api`; the constant is referenced from `chrome_switches`), and policy-installed (force-installed) extensions also skip the infobar. Needs a browser launch flag; we cannot add it to an already running browser. For the user's own flag files (e.g. `~/.config/chromium-flags.conf`, `brave-flags.conf` exist on this Omarchy machine) it is a viable opt-in. Which specific builds honour it: test per browser.
- Detaching between tasks (and attaching lazily) keeps the bar mostly hidden; but SW keepalive then relies on the native port heartbeat + alarms.

### 3.3 Attaching to app windows and focus

- `chrome.debugger.attach({tabId})` works on any tab the Tabs API can see; an `--app=URL` window is a normal `Browser` of `TYPE_APP` with one WebContents. The attach restriction code (above) is URL/policy based, not window-type based. App windows are reported to extensions as window type `app` (see 7), and visible to extensions (only platform apps are filtered out). **UNVERIFIED** end-to-end; test attach + screenshot in an `--app` window.
- `chrome.debugger.attach` does not focus or activate the tab (it only attaches an agent host client). Verified by absence in [DBGSRC] (no activation call), runtime test **UNVERIFIED**.

### 3.4 Background tabs, occlusion, input

What is documented by CDP (src `third_party/blink/public/devtools_protocol/domains/*.pdl`):
- `Emulation.setFocusEmulationEnabled`: "Enables or disables simulating a focused and active page" (experimental). Affects focus state (`document.hasFocus()`, focus/blur), not tab visibility.
- `Page.setWebLifecycleState`: only `frozen` or `active`; cannot force visible.
- `Page.bringToFront`: "Brings page to front (activates tab)". It does change the active tab.
- `Target.activateTarget` is the Target-domain equivalent (same effect).

Reports (not official, so UNVERIFIED but consistent):
- `Input.dispatchMouseEvent` on an inactive tab "waits for the tab to be active": https://github.com/ChromeDevTools/devtools-protocol/issues/89
- `Page.captureScreenshot` hangs on tabs with `visibilityState === "hidden"`; renderer JS still responds: https://claudeissues.com/issue/78533-claude-in-chrome-page-capturescreenshot-times-out-30s-on-any-tab-whose-visibilit
- devtools-dev thread: CDP cannot force "hidden", and focus emulation can only report visible: https://groups.google.com/a/chromium.org/g/devtools-dev/c/vAV3alb3QZ4
- Puppeteer background-tab click/screenshot issues, workaround is `bringToFront`: https://lightrun.com/answers/puppeteer-puppeteer-pageclick-in-background-tabs-are-not-working

Mechanism (reasoning, **UNVERIFIED**): a non-selected tab in a window has a hidden
WebContents, so its renderer widget is hidden: no frames produced, rAF paused,
screenshots and input acks stall. A window that is merely covered by other
windows is not "hidden" on Linux (native occlusion tracking is Windows/macOS
only; no X11/Wayland occlusion calculator that I know of), but a minimised
window is hidden.

How to get layout and input without stealing the user's focus (the plan to test):
1. Give each agent-driven tab its own window, so it is the *selected tab of its window* (never hidden): `chrome.windows.create({url, type:'normal', focused:false, state:'normal'})`. [windows API: `focused:false` opens an inactive window, https://developer.chrome.com/docs/extensions/reference/api/windows]. Do not minimise. Test: `visibilityState`, screenshot, `Input.dispatchMouseEvent` in such a window while another window has focus.
2. Add `Emulation.setFocusEmulationEnabled {enabled:true}` on attach so the page believes it is focused (needed for `:focus`, caret, keyboard handling, `focus` events).
3. Optional: launch flags `--disable-renderer-backgrounding --disable-backgrounding-occluded-windows --disable-background-timer-throttling` via the user's flag file (reduces throttling; does not change tab-hidden state).
4. Fallback when a user's tab is in a background position in a window we do not own: `chrome.tabs.update(tabId,{active:true})` within that window, which switches the selected tab but does not focus the window (changes what the user sees in that window though), or `Page.bringToFront` (more intrusive). Make this opt-in.
5. `Input.insertText` goes through the focused element; verify it works on focus-emulated non-active-window pages (**UNVERIFIED**).

---

## 4. Events and I/O features

### 4.1 JavaScript dialogs
Page domain (enable with `Page.enable`):
- Event `Page.javascriptDialogOpening {url, message, type, hasBrowserHandler, defaultPrompt?, frameId}` for alert, confirm, prompt, beforeunload.
- Command `Page.handleJavaScriptDialog {accept, promptText?}`.
- If no handler resolves it the page execution **stalls**; `hasBrowserHandler` says whether a dialog UI exists.
Source: src `.../domains/Page.pdl` lines 916-922 and 1587-1602.
Design: always keep `Page.enable` and a dialog handler on attached tabs, with a policy (report to agent, auto-dismiss on timeout). Dialogs on tabs we have not attached to block the page; an alert on a non-attached tab cannot be seen via debugger.

### 4.2 File choosers
- `Page.setInterceptFileChooserDialog {enabled, mode?}` suppresses the native dialog and emits `Page.fileChooserOpened {frameId, mode: selectSingle|selectMultiple, backendNodeId?, type?}` (Page.pdl 1329-1409). With the new browser-side `mode: "handle"` it also intercepts File System Access pickers and emits a `requestId`, resolved by `Page.handleFileChooser` (experimental, newer Chrome). Plain `<input type=file>` via renderer interception gives `backendNodeId`.
- Then `DOM.setFileInputFiles {files:[abs paths], backendNodeId}`.
- **Key constraint**: in src `content/browser/devtools/protocol/dom_handler.cc`, `SetFileInputFiles` returns "Not allowed" unless `allow_file_access_`, and for extension debugger clients `MayReadLocalFiles()` returns the extension's **"Allow access to file URLs"** toggle ([DBGSRC] line 1159). So: local paths work only if the user enables that toggle in `chrome://extensions` for our extension (per profile, per browser, manual; unpacked default is off). The host (not the extension) must provide the absolute path (the browser process reads it; the file must be readable by the browser user, not sandboxed Flatpak).
- Fallback without the toggle: pass bytes in-page: `Runtime.callFunctionOn` building `new File([bytes], name)` with `DataTransfer`, assign `input.files` and dispatch `input`/`change`. Size limited by the 64 MiB inbound message and CDP message size (UNVERIFIED limit).
- Download dialog is not a file chooser; see 4.3.

### 4.3 Downloads (no debugger needed)
`chrome.downloads` ([docs](https://developer.chrome.com/docs/extensions/reference/api/downloads), permission `"downloads"`):
- `onCreated(DownloadItem)` at start; `onChanged({id, state?, filename?, danger?, error?, ...})` with `current/previous`; `bytesReceived`/`estimatedEndTime` changes are not reported.
- `DownloadItem.filename` is the **absolute local path**; `finalUrl` after redirects; `state` in_progress/interrupted/complete; `byExtensionId` identifies extension-initiated ones.
- Final filename may only appear in `onChanged` after the name is determined (Chrome may rename for conflicts, `foo (1).pdf`). Wait for `state: complete` then `downloads.search({id})` for the final path. `exists` can be stale (checked at most every 10 s).
- `onDeterminingFilename` lets us rename but only relative paths under the Downloads dir, one listener per extension, and it delays all downloads: use only if needed.
- Docs do not say that page-initiated downloads are covered, but `onCreated` is the standard way to see all downloads in the profile (**UNVERIFIED** for incognito: needs "allowed in incognito").

### 4.4 Navigation and load
- `chrome.webNavigation` (permission `"webNavigation"`): `onBeforeNavigate -> onCommitted -> onDOMContentLoaded -> onCompleted`, or `onErrorOccurred`; `onHistoryStateUpdated` for SPA; `onCreatedNavigationTarget` for new tabs from links. `frameId 0` = main frame; `documentId`, `documentLifecycle` available. Works without the debugger and without an infobar, wakes the SW. https://developer.chrome.com/docs/extensions/reference/api/webNavigation
- CDP `Page.lifecycleEvent` (`init`, `DOMContentLoaded`, `load`, `firstContentfulPaint`, `networkIdle`...) and `Page.frameNavigated`/`loadEventFired` give finer states (network idle) but need an attached debugger.
- Design: use webNavigation as the always-on source for "navigation done", CDP lifecycle only for attached tabs and for network idle.

---

## 5. Identity and profile discovery

### 5.1 `chrome.identity.getProfileUserInfo`
- Needs manifest permission `identity.email`; without it you get empty fields. `accountStatus: 'ANY'` (primary account exists, even without sync) vs default `'SYNC'`. Returns `{email, id}` where `id` is the Gaia id; both empty if not signed in. [identity docs](https://developer.chrome.com/docs/extensions/reference/api/identity)
- Works offline, only for the profile's primary account.
- Chromium forks without Google sign-in (Brave, Vivaldi, Helium and probably Chromium without API keys) are expected to return empty. **UNVERIFIED**. Note that Brave/Helium `Local State` entries still *have* `gaia_id`/`user_name` keys (local), but the values are likely empty. Do not make email a required identifier.
- Warning text for `identity.email` permission: **UNVERIFIED** (no install warning matters for unpacked dev use).

### 5.2 `Local State` -> `profile.info_cache` (local inspection of keys)
`<user-data-dir>/Local State` JSON: `profile.info_cache` is a dict keyed by **profile folder name** (`Default`, `Profile 1`, `Profile 2`...). Keys observed (Chromium and Helium): `name` (display name), `user_name` (email of primary account), `gaia_id`, `gaia_name`, `gaia_given_name`, `hosted_domain`, `is_managed`, `is_ephemeral`, `avatar_icon`, `active_time`, `is_using_default_name`, `is_consented_primary_account`, `metrics_bucket_index`, ... Brave has the same minus `gaia_name`/`gaia_given_name` in the single profile checked. Also `profile.last_used`, `profile.last_active_profiles`, `profiles_order`.
So mapping folder -> profile is trivial: the dict key is the folder name. `last_used` is *not* "profile of this extension instance"; do not rely on it.
(Local: Brave `Local State` had one profile `Profile 2`; Helium had `Default`, `Profile 1`, `Profile 4`; Vivaldi and Edge dirs had no `Local State` here, i.e. not run on this machine.)

### 5.3 Can the extension learn its profile path?
No API exposes the profile directory or user-data-dir to extensions. (Not documented anywhere; `chrome.runtime.getURL` gives only `chrome-extension://<id>/`.) Extension id is the same in every profile, so it does not discriminate profiles.

### 5.4 Storage-nonce plan (profile discovery)
- Storage location: `<profile>/Local Extension Settings/<extension-id>/` is a LevelDB dir. **Observed (local)** for Helium `Default`: `000004.log`, `*.ldb`, `CURRENT`, `LOCK`, `LOG`, `MANIFEST-*`, and the `.log` file contained plain-text JSON values (strings visible with `strings`), with a recent mtime. So writes land in the `.log` (write-ahead log) as uncompressed records (compression is only applied in `.ldb` tables).
- Visibility to other processes: LevelDB appends to the log with a `write()` syscall per batch (no fsync unless `sync` option), so the data is in the kernel page cache and readable by other processes immediately after the write returns. The `storage.local.set` promise resolves after the backend write returns. Expect small ms delay. Exact flush behaviour in Chromium's env wrapper: **UNVERIFIED**, test with a loop.
- Caveats: LevelDB may compact `.log` into `.ldb` (then values are snappy-compressed in `.ldb` tables and the nonce may not be greppable with `strings`; search `.log` first and fall back to a tiny LevelDB reader or `grep -a` on both); `LOCK` is held by the browser so open read-only by raw file scan, not with a LevelDB library. Keep the nonce key stable and use a long random value so a raw byte scan is unambiguous. Use `storage.local` (not `storage.session`, which is in memory).
- Profiles to scan: folders listed in `Local State` `info_cache` (cheaper and exact) rather than globbing `Profile *`.
- Alternative that needs no scan (stronger): host reads `/proc/$PPID/cmdline` for `--user-data-dir`/`--profile-directory` (only present when passed on the command line; the default launch has neither) and `/proc/$PPID/exe`, and combine with the nonce to resolve which profile. This also identifies the browser build (Brave vs Chromium vs Helium) without guessing from the manifest folder. **UNVERIFIED** on each browser (some launchers use wrappers/zygote; the host's parent should still be the main browser process).
- Alternative candidate: the `--reconnect-command` argument (1.3), currently flag-gated.

### 5.5 Unrelated but handy
`chrome.runtime.getPlatformInfo`, `navigator.userAgentData.brands` / `chrome.runtime.getManifest` identify the browser family (UA brands give "Brave"/"Microsoft Edge"; Helium/Vivaldi may report "Chromium"): **UNVERIFIED**.

---

## 6. Unpacked extension IDs and loading

### 6.1 ID derivation (src `components/crx_file/id_util.cc`)
- ID = first 16 bytes of SHA-256 of the input, hex-encoded, each hex digit remapped `0-9a-f` -> `a-p` (32 chars).
- Input with a manifest `key`: the DER public key bytes (base64-decoded `key` value) (`extension.cc` / `unpacked_installer.cc` -> `GenerateId(public_key_bytes)`).
- Unpacked without `key`: `GenerateIdForPath(path)` = SHA-256 of the (platform-normalized) absolute path bytes. So a moved/renamed dir gives a new id, and the id differs per machine/path.
So: put a fixed `key` in `manifest.json` and the id is stable across paths, browsers and machines.

### 6.2 Generating a key
[Manifest `key` docs](https://developer.chrome.com/docs/extensions/reference/manifest/key) only describe the Web Store dashboard route. Local route (standard practice; verify the id): 
```
openssl genrsa 2048 | openssl pkcs8 -topk8 -nocrypt -out key.pem
openssl rsa -in key.pem -pubout -outform DER | base64 -w0    # -> manifest "key"
openssl rsa -in key.pem -pubout -outform DER | sha256sum | head -c32 | tr 0-9a-f a-p   # -> extension id
```
Commit the public `key` and derived id; keep `key.pem` private (needed only if we later pack a CRX). Native manifest: `"allowed_origins": ["chrome-extension://<id>/"]`.

### 6.3 `--load-extension`
- Google Chrome (branded) 137+: **ignored**. In current src `extension_service.cc`:
  `#if GOOGLE_CHROME_BRANDING && !IS_CHROMEOS: LOG(WARNING) << "--load-extension is not allowed in Google Chrome, ignoring."; return;`. Unconditional, no feature flag in main. The interim feature `DisableLoadExtensionCommandLineSwitch` is **not present** in main, so do not plan around it (it may have existed in M136-M13x as a rollout; UNVERIFIED). PSA: https://groups.google.com/a/chromium.org/g/chromium-extensions/c/1-g8EFx2BBY/m/S0ET5wPjCAAJ
- Still works in Chromium, Chrome for Testing, and other non-Chrome-branded builds (Brave/Helium/Vivaldi/Edge builds: **UNVERIFIED** each) unless: Enhanced Safe Browsing is on, or enterprise policy `ExtensionInstallTypeBlocklist: command_line` (code above).
- `--disable-extensions-except=<path>` is a companion switch; it has a feature kill switch `kDisableDisableExtensionsExceptCommandLineSwitch`.
- Other options: WebDriver BiDi `webExtension.install` with `--remote-debugging-pipe --enable-unsafe-extension-debugging` (Oliver Dunk, same PSA thread) works on branded Chrome; `Extensions.loadUnpacked` over CDP requires the same flags (UNVERIFIED).

### 6.4 Manual install
`chrome://extensions` (also `brave://extensions`, `vivaldi://extensions`, `edge://extensions`, `helium://extensions` presumed) -> Developer mode -> Load unpacked -> pick the folder. Edge docs describe the same flow ([NM-Edge]). The "Allow access to file URLs" toggle is on the extension's details page (needed for 4.2 local paths). Chrome shows a "disable developer mode extensions" nag on start; Edge/Brave similar. Unpacked extensions are per-profile: each profile needs its own load (with a fixed `key` the id is the same).

---

## 7. App windows (`chromium --app=URL`, Omarchy web apps)

From src `chrome/browser/extensions/browser_extension_window_controller.cc` (`GetTabsWindowType`):
- `Browser::TYPE_APP` (what `--app=URL` creates, including PWAs) -> `chrome.windows` type **`app`**.
- `TYPE_APP_POPUP` and `TYPE_POPUP` -> `popup` (the comment says app-popups map to popup because `windows.create({type:'popup'})` uses `CreateForAppPopup`).
- `TYPE_NORMAL` -> `normal`; devtools -> `devtools`; floating/PiP -> `normal` (TODO acknowledged).
- Visibility: only platform apps are filtered from seeing windows; ordinary extensions see `app` windows via `windows.getAll`/`tabs.query` (`IsVisibleToTabsAPIForExtension`). The docs call `app` deprecated for the API but it is still emitted ([windows docs](https://developer.chrome.com/docs/extensions/reference/api/windows)). `windows.create` accepts only normal/popup/panel.
- Tab groups: `Browser::Browser` constructs `TabStripModel` with group support disabled for app browsers (source comment: "Tab groups are disabled for app browsers"). `chrome.tabs.group` returns `ExtensionTabUtil::kTabStripDoesNotSupportTabGroupsError` when the target window lacks group support ([tabs_api.cc] `TabsGroupFunction`). Moving tabs into an app window is also restricted: `MoveTabToWindow(..., allow_other_window_types=false)`.
- `chrome.tabs.create({windowId: appWindowId})`: the tab-strip editing code checks `IsTabStripEditable` and window type via `allow_other_window_types`; app windows are single-tab and not meant to host extra tabs, so expect an error or the new tab opening in a normal window. **UNVERIFIED**, test; our design must not assume it.
- A tab in an `app` window is a normal tab for `chrome.tabs.*`, `chrome.debugger`, `tabs.update`, `tabs.remove`, `windows.update({focused})`.

---

## Implications for our design

1. **Install per user-data-dir, not per browser name.** Write the host manifest to `<user-data-dir>/NativeMessagingHosts/<name>.json` for every detected install (default dirs above, plus any running process whose `/proc/<pid>/cmdline` has `--user-data-dir`). Custom user-data-dirs do not read `~/.config/<browser>`. Windows-only `--parent-window` is irrelevant. Keep a table of {browser id, linux dir, macOS dir}; Helium dir is `net.imput.helium` on Linux (verified locally).
2. **Host contract**: argv[1] is the extension origin; cwd is the host binary's dir; stdin EOF means browser/port gone -> exit immediately; stderr goes to browser stderr (log to a file under `$XDG_RUNTIME_DIR` or state dir). Host->browser frames <= 1 MiB (chunk), browser->host <= 64 MiB.
3. **Pin the extension id with a `key`** so `allowed_origins` is static: `chrome-extension://<id>/`. Generate it once, commit pub key; document path-hash IDs as a dev gotcha.
4. **Loading**: Chrome stable cannot use `--load-extension` (137+); users load unpacked via developer mode once per profile. For our own tests use Chromium or Chrome for Testing with `--load-extension`, or BiDi/`--remote-debugging-pipe`. Tell users to enable "Allow access to file URLs" if they want upload by path.
5. **SW liveness**: top-level listeners; reconnect `connectNative` in `onDisconnect`; host sends ~20 s heartbeats (do not rely on an idle native port alone after Chrome 114); `chrome.alarms` at 30 s as safety net; any attached debugger session pins the SW (confirmed in source). Persist tab/session state in `storage.session`.
6. **Profile identification**: nonce via `storage.local` + scan of `Local State` `info_cache` keys is workable (the `.log` is plain JSON, observed locally). Verify the write-visibility timing and compaction case first; combine with `/proc/$PPID/cmdline` to identify the browser build and user-data-dir; leave `--reconnect-command` (flag-gated) as a future cheap upgrade. Do not require `identity.email`; treat email as optional metadata (empty in non-Google forks).
7. **Debugger lifetime vs infobar**: bar is global, shows at attach, closes 5 s after last detach. Attach lazily per task and detach when idle for the best UX; optional power-user path: `--silent-debugger-extension-api` in the browser's flags file, or policy-installed extension (both suppress the bar).
8. **Background tabs**: assume hidden tabs do not render/ack input. Prefer an agent-owned window per tab (`focused:false`, not minimised) plus `Emulation.setFocusEmulationEnabled`; fall back to `tabs.update active` / `Page.bringToFront` only on opt-in. Must test on Linux (X11 and Wayland/Hyprland) and macOS.
9. **Dialogs and choosers**: attach with `Page.enable`; handle `javascriptDialogOpening` (an unhandled one stalls the page). Use `setInterceptFileChooserDialog` + `DOM.setFileInputFiles`, but local paths need the file-URL toggle; otherwise fall back to in-page `DataTransfer` with bytes.
10. **Downloads and navigation without the debugger**: `chrome.downloads` (`onCreated` / `onChanged` -> `search({id})` for absolute path) and `chrome.webNavigation` are the always-on channels; the debugger is for actions and rich lifecycle only.
11. **Omarchy/app windows**: `--app` windows appear as type `app`, can be debugged and driven via `tabs`/`windows`, but cannot be grouped (`tabs.group` fails) and may not accept `tabs.create`. Our tab model must use window type and never assume groups or multiple tabs there.
12. **Flatpak/snap**: unsupported in v1; detect and explain.

## UNVERIFIED checklist (test ourselves)
- Idle `connectNative` port alone keeping the SW alive after Chrome 114; heartbeat interval.
- Host env inheritance detail; kill delay after port close; `/proc/$PPID` is the browser main process in all six browsers.
- Brave/Vivaldi/Helium/Edge system-wide dirs, macOS user dirs for Brave/Vivaldi/Helium.
- Per-method blocks inside allowed CDP domains (`Page.*`, `Target.*`, `Fetch.*`).
- Attach in `--app` windows; `tabs.create` into an app window; `tabs.group` error text.
- Background/hidden tab behaviour for `captureScreenshot`, `Input.dispatchMouseEvent`, `Input.insertText`, and the "own window per tab, unfocused" approach on X11, Wayland, macOS.
- LevelDB `.log` write visibility timing and compaction; `identity.getProfileUserInfo` in Brave/Vivaldi/Helium/Chromium; identity.email warning text.
- `--load-extension` in Brave/Helium/Vivaldi/Edge builds; `--silent-debugger-extension-api` honoured by each fork.
- Downloads: page-initiated and incognito visibility to `chrome.downloads`.
- Current behaviour of DevTools-open detaching the extension debugger in recent Chrome.
