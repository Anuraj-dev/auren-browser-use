# Prior art for auren-browser-use

Research date: 2026-12-08. Sources are source files and docs read on GitHub (raw URLs below). Where a statement is my inference and not in the source, it is marked **(inference)**. Licenses were read from each repo's `LICENSE` file (first lines) and mapped to SPDX ids.

Our design, for reference: Chrome MV3 extension (TS) + one Rust binary `abu` (native host, Unix socket broker, CLI, MCP, TUI); several browsers/profiles at once; normal and `--app` windows; real CDP input via `chrome.debugger`; compact AX snapshot with stable refs + diff; pushed events; background mode; detach per turn; allow/block lists; page text marked untrusted.

## Summary table

| Project | License (SPDX) | Transport to browser | Snapshot source | Ref format |
|---|---|---|---|---|
| Playwright MCP + extension | Apache-2.0 | Extension opens WS to client on loopback; CDP over WS, extension proxies to `chrome.debugger` | DOM walk in injected script (not CDP AX) | `[ref=e12]`, `e` + global counter, expando on element |
| Playwriter | MIT | Extension WS to local relay `:19988`; relay exposes CDP | CDP `Accessibility.getFullAXTree` + DOM attrs | `e1`..., or `data-testid` when present |
| agent-browser | Apache-2.0 | Rust daemon, direct CDP (also `--cdp`, `--auto-connect`) | CDP `Accessibility.getFullAXTree` | `@e1` / `[ref=e1]`, durable per document |
| Chrome DevTools MCP | Apache-2.0 | Puppeteer over CDP (`--autoConnect`, `--browserUrl`) | Puppeteer AX snapshot (CDP AX) | uid `<snapshotId>_<n>` |
| mcp-chrome | MIT | Native messaging host (Node) + Fastify HTTP MCP on `127.0.0.1:12306` | Content-script DOM walk | `ref_<n>` via WeakRef map |
| Open Browser Use | MIT | MV3 ext + Go native host + Unix socket per host | none built in (raw CDP exposed) | n/a |
| WebMCP (W3C CG proposal) | W3C Software and Document License (2023); GitHub reports NOASSERTION, no SPDX id | page JS API | n/a | n/a |

---

## 1. Playwright MCP, extension mode ("Playwright Extension")

License: **Apache-2.0** (https://raw.githubusercontent.com/microsoft/playwright-mcp/main/LICENSE and https://raw.githubusercontent.com/microsoft/playwright/main/LICENSE, both "Apache License Version 2.0"). The extension source lives in the `microsoft/playwright` monorepo, `packages/extension/`, not in playwright-mcp.

### Connection model (very relevant)
Source: https://raw.githubusercontent.com/microsoft/playwright/main/packages/extension/design.md
- Reversed direction: the client (Playwright process) listens on a **loopback port** and launches the browser at the extension's `connect.html?mcpRelayUrl=ws://127.0.0.1:...&protocolVersion=3&client=...&token=...&tabGroup=...&background=true`. The extension then **opens the WebSocket to the client** (an extension cannot listen on a port). The WS is then plain flat-session CDP (`{id, method, params, sessionId}`), and Playwright treats it as `connectOverCDP`.
- The extension is a **CDP facade**: each owned tab becomes a fake page target with session id `pw-tab-<n>`. `ClientSession` answers browser-level commands itself (`Browser.getVersion` = `Chrome/Extension-Bridge`, `Target.setAutoAttach`, `Target.createTarget` -> `chrome.tabs.create`, `Target.closeTarget` -> `chrome.tabs.remove`, `Browser.setDownloadBehavior` -> no-op) and forwards everything else to `chrome.debugger.sendCommand`.
- Profile targeting: endpoint `extension://<channel>[/<profile dir>][?userDataDir=..&executablePath=..]`, e.g. `extension://chrome/Profile 1`; MCP flag `--profile-dir-name "Profile 1"` (default: last used profile that has the extension). The client checks the profile has the extension installed by reading the profile on disk.
- Ownership: "each tab has zero or one owner; one object (`TabRegistry`) changes owners." Clients cannot send to tabs they do not own (unknown session id -> `No tab found for sessionId`).
- Refused CDP methods (`cdpPolicy.ts`): `Storage.setCookies`, `Storage.clearCookies`, `Network.clearBrowserCookies`, `Network.clearBrowserCache`, `Browser.grantPermissions/resetPermissions/setPermission`, `Target.attachToTarget`, `Target.activateTarget`. Reads like `Storage.getCookies` are allowed. https://raw.githubusercontent.com/microsoft/playwright/main/packages/extension/src/cdpPolicy.ts
- Service worker keepalive: call an extension API every 20 s while a session is open; listeners for tab/group/debugger events are registered only while a session is open (so browsing without a client never wakes the worker). On worker restart it detaches stale debuggers and greys out groups it recorded in `chrome.storage.session`.
- Debugger lost mid-session (`target_closed` e.g. navigation to an unsupported scheme): re-announce the tab 150 ms later, at most once per 3 s per tab, and re-attach. `chrome:`/`edge:`/`devtools:` URLs cannot be attached; wait until navigation.
- Auth: connect page asks the user to approve unless a `token` (stored in the extension, env `PLAYWRIGHT_MCP_EXTENSION_TOKEN`) is passed; the connect page shows free tabs / free groups to pick from. Host of relay URL must be loopback.

### Flags (https://raw.githubusercontent.com/microsoft/playwright-mcp/main/README.md)
- `--extension`, `--profile-dir-name <name>`, `--cdp-endpoint`.
- `--background`: "do not activate controlled tabs or focus the browser window". Implemented in the extension: `Target.createTarget` with `background` creates `active:false`; `Page.bringToFront` and `Target.activateTarget` return an empty result without doing anything.
- `--no-tab-group`, `--session-name <name>` (= tab group title), `--session-color` (blue, red, yellow, green, pink, purple, cyan, orange), `--resume-session`, `--close-tabs-on-disconnect`. Group colour defaults to the first colour no other client group uses; `grey` is reserved for "orphaned group".
- Tab group <-> ownership invariant: tab in client group iff owned by that client. All group mutations go through one serial queue that retries for 1.5 s (Chrome refuses group changes while the user drags a tab). **Popup-window tabs cannot be grouped** and stay owned but ungrouped, the same limitation as `--app` windows for us.
- `--allowed-origins` / `--blocked-origins` (semicolon-separated). Blocklist evaluated first; with only a blocklist, everything else is allowed. The docs say explicitly: **"does not serve as a security boundary and does not affect redirects."** Navigation check is `context.checkUrlAllowed(url)` in `tab.ts` (client-side check on tool navigation plus request routing), not enforced inside the browser.
- `--secrets <dotenv file>`: values are replaced in tool responses by their key name (`redactSecrets` on every response text and every file written), and `substituteSecrets` in generated code. So the model sees `<secret>NAME</secret>` style placeholders and never the value. https://raw.githubusercontent.com/microsoft/playwright/main/packages/playwright-core/src/tools/backend/response.ts
- `--snapshot-mode full|none`, `--snapshot-boxes` (adds `[box=x,y,w,h]` viewport-relative CSS px), `browser_snapshot` args `depth`, `target` (ref or selector), `filename`.

### Snapshot and refs
Source: https://raw.githubusercontent.com/microsoft/playwright/main/packages/injected/src/ariaSnapshot.ts
- **Built by a DOM walk in an injected script** (`generateAriaTree`, own role/name computation in `roleUtils`), **not** `Accessibility.getFullAXTree`. Mode `'ai'`: visibility `ariaOrVisible`, refs only for elements that are visible and `receivesPointerEvents` (`refs: 'interactable'`), `includeGenericRole`, `renderCursorPointer` (adds `[cursor=pointer]` so click targets without ARIA roles are visible).
- Ref assignment (`computeAriaRef`): global counter `lastRef`, ref = `refPrefix + 'e' + (++lastRef)`, stored **as an expando `_ariaRef` on the DOM element** with `{role, name, ref}`. Reused on the next snapshot **iff role and name are unchanged**; otherwise a new number. Frames get a `refPrefix` (so iframe refs are `f1e3`-style).
  - Stability rule: same element + same role + same accessible name = same ref across snapshots. Name change = new ref. Counter never resets, so a ref never silently points at something else.
- Snapshot rendered as YAML-ish text: `- button "Submit" [ref=e12] [cursor=pointer]`, `- textbox "Email" [ref=e3]: value`.
- Response assembly: each tool result has `### Result`, `### Modal state`, `### Snapshot`, plus open-tabs header only when changed (`headerSnapshot().changed`). Page tools registered by the page via WebMCP are also listed under `WebMCP tools` (Playwright 1.64+).
- No snapshot diff in the MCP response; every action returns a full snapshot (or `none`). `browser_find_in_snapshot` exists to avoid re-reading a large tree.

### Settling (`tools/backend/utils.ts` `waitForCompletion`)
Wrap the action; record all `request` events during it; after the action wait **500 ms settle**; if a navigation request was seen, wait for `load` (10 s cap); else wait for response bodies `finished()` of document/stylesheet/script/xhr/fetch requests (5 s cap) and settle another 500 ms. Simple and robust.

### Borrow
1. Extension-as-CDP-facade with per-tab session ids and ownership table; refuse the dangerous browser-wide methods.
2. `--background` semantics: swallow `bringToFront`/`activateTarget`, create tabs `active:false`.
3. Ref reuse rule (same element + role + name keeps ref; monotonic counter; frame prefix).
4. `[cursor=pointer]` hint and `receivesPointerEvents` filter for refs.
5. Secrets redaction on every outbound string.
6. Service-worker lifecycle tricks: 20 s keepalive, listeners only while a session is open, orphan-recovery via `chrome.storage.session`.
7. Group colour allocation and serial group-mutation queue with 1.5 s retry.

### Avoid
- Origin allow/block implemented only in the client/tool layer; the docs themselves say it is not a boundary. Enforce in the broker/extension on every navigation **and** sub-request/redirect (`chrome.debugger` `Fetch.requestPaused`, or `webNavigation` + `declarativeNetRequest`) and say what is best-effort.
- Making every action return a full snapshot (token cost); we want a diff.
- DOM-walk role/name computation as our own engine (large `roleUtils`); see AX-vs-DOM conclusion below.

---

## 2. Playwriter (remorses/playwriter)

License: **MIT** (https://raw.githubusercontent.com/remorses/playwriter/main/LICENSE, "Copyright (c) 2026 Tommy D. Rossi").

### Architecture
README https://raw.githubusercontent.com/remorses/playwriter/main/README.md: extension (`extension/src/background.ts`) connects by WebSocket to a local relay `ws://127.0.0.1:19988/extension`; the agent connects to `/cdp/:id` on the same relay, which speaks CDP (so `chromium.connectOverCDP` works). Remote mode tunnels the relay through Cloudflare (not relevant). One `execute` MCP tool takes JS code with `page`, `state`, `snapshot()`, helpers.

### Browser/profile identity with email
https://raw.githubusercontent.com/remorses/playwriter/main/extension/src/background.ts (`getExtensionIdentity`, ~l.250-290, ~l.420):
- Browser name: `navigator.userAgentData.brands` (brave appears in brands; Edge too) + `getHighEntropyValues(['fullVersionList'])`, with `navigator.userAgent` fallback (`Brave`, `Edge`, `Chrome`...).
- **Account email: `chrome.identity.getProfileUserInfo({accountStatus:'ANY'})`** with a 2 s timeout, returns `{email, id}`. Needs manifest permissions `identity` and `identity.email`. Empty string when the profile is not signed in to Chrome Sync (so common in Chromium/Helium builds).
- Extension passes `browser`, `email`, `id`, `installId` (random per install, in `chrome.storage`), `v` as query params when it connects to the relay. Relay keys connections by this identity, which fixed "cross-browser relay takeovers" noted in a code comment.
- Agent-side `selectBrowser(browsers)` receives `[{id, browser:'Brave', email:'me@work.com', activeTabs, playwriterVersion}]` and picks one; no profile folder is reported.
- **Gap for us**: the extension cannot learn its profile folder name or profile display name via an API. **(inference)** Our native host can get it: Chrome launches the host as a child, so `/proc/<ppid>/cmdline` gives `--user-data-dir`/`--profile-directory` (absent for the default profile, then `Default`), and `<user-data-dir>/Local State` -> `profile.info_cache.<dir>.{name,user_name,gaia_name}` gives display name and email. That matches what Open Browser Use does for profile names (section 7). Cross-check email from `chrome.identity` against `info_cache.user_name`.

### Screenshots with labels
Files: https://raw.githubusercontent.com/remorses/playwriter/main/playwriter/src/aria-snapshot.ts (`showAriaRefLabels`, `getLabelBoxesForRefs`, `screenshotWithAccessibilityLabels`) and https://raw.githubusercontent.com/remorses/playwriter/main/playwriter/src/a11y-client.ts (`renderA11yLabels`). Docs: https://raw.githubusercontent.com/remorses/playwriter/main/website/src/pages/docs/visual-labels.mdx
1. Take the AX snapshot (refs are tied to `backendNodeId`).
2. Keep refs whose role is in `INTERACTIVE_ROLES`.
3. For each, `DOM.getBoxModel({backendNodeId})` with a per-call timeout and a semaphore (24 concurrent). Box = bounding rect of the `border` quad (`buildBoxFromQuad`).
4. Inject a `position:fixed; z-index:2147483647; pointer-events:none` container with an SVG (connector lines/arrows) and one absolutely positioned `div` per label (bold 12 px, `padding 1px 4px`, role-coloured vertical gradient + border; yellow links, orange buttons, coral inputs, pink checkboxes...). Label sits **above the box's top-left** (`top = max(0, y-17)`), width estimated `chars*7+8`.
5. **Overlap handling: greedy; skip the label if it intersects any already placed label** (so dense UIs lose some labels; hidden ones still exist in the text snapshot). Skip boxes with zero size or fully outside the viewport.
6. `Page.captureScreenshot`, then remove the container. Labels auto-remove after 30 s as a safety net.
7. Label text is the short ref (`e5`), identical to the snapshot ref, so vision and text modes share one ref space.
- Borrow: this exact pipeline, but we can do it without injecting into the page by using `Overlay.highlightNode`-style drawing or by compositing labels onto the PNG in Rust (`image`/`tiny-skia`) from `DOM.getContentQuads` boxes. That avoids page-visible DOM mutations and CSP/`Trusted Types` issues, and the overlap/greedy placement can be improved (try 4 candidate positions). **(inference)**

### Snapshot
`getAriaSnapshot` calls **`Accessibility.getFullAXTree`** (also for OOPIF sessions), joins to DOM attributes via `backendDOMNodeId` (`DOM.getDocument`/attributes), and builds `role=button[name="Submit"]` locators. Interactive-only filter keeps interactive roles plus label text, "context roles" and wrapper hoisting (`SKIP_WRAPPER_ROLES`: generic, group, none, presentation). **Stable refs: if the element has `data-testid`/`data-test-id`/`data-pw`/id-ish attributes, the ref IS that attribute value**; otherwise `e1, e2, ...` renumbered per snapshot (`buildShortRefMap`). So generic refs are not stable across snapshots in Playwriter (unlike agent-browser).

### Avoid
- Per-snapshot renumbering of short refs.
- Letting the agent run arbitrary Playwright JS (large attack surface for a voice assistant).
- Cloudflare tunnel/remote features.

---

## 3. agent-browser (vercel-labs/agent-browser)

License: **Apache-2.0** (https://raw.githubusercontent.com/vercel-labs/agent-browser/main/LICENSE, "Apache License"; README badge also Apache-2.0). Native **Rust** CLI + daemon in `cli/src/native/` (same language as `abu`; good to read).

### Snapshot
https://raw.githubusercontent.com/vercel-labs/agent-browser/main/cli/src/native/snapshot.rs , docs https://raw.githubusercontent.com/vercel-labs/agent-browser/main/docs/content/docs/commands.mdx
- **CDP `Accessibility.getFullAXTree`** per frame session (iframes inlined under the `Iframe` node; refs carry frame context), joined to DOM by `backendDOMNodeId`.
- Flags: `-i` interactive only (recommended), `-c` compact (drop empty structural nodes), `-d N` depth, `-s <css>` scope, `-u` URLs. MCP snapshots default to interactive.
- Output line: `@e2 [button] "Submit"` (CLI) / `button "Submit" [ref=e4]` in diffs.
- **Cursor-interactive augmentation**: `find_cursor_interactive_elements` finds elements with `cursor:pointer`, `onclick`, `tabindex` that the AX tree does not mark interactive and adds them (drops those already native-interactive in the AX pass; promotes hidden inputs inside them). Fixes the "div-with-click-handler" gap of pure AX.
- **Modal scoping**: while a visible `aria-modal` dialog is open, the snapshot shows only the topmost dialog; "topmost" is decided by paint order from `DOMSnapshot` (`modal_dialog_paint_orders`), not z-index/DOM order.
- Duplicate role+name pairs get an `nth` disambiguator (`RefEntry.nth`), and "hint" display strings are shortened/disambiguated with unique windows.

### Ref stability (the important part)
https://raw.githubusercontent.com/vercel-labs/agent-browser/main/cli/src/native/element.rs (`RefMap`, `DocumentRefs`, `durable_ref`, `remember_durable_ref`, `for_snapshot`, `commit_snapshot`, `observe_document`)
- `RefEntry { backend_node_id, role, name, nth, selector, frame_id, loader_id }`.
- **Durable refs: per (page session, frame) keep `HashMap<backendNodeId, ref>` scoped to the document's `loaderId`.** A new snapshot looks up each AX node's `backendNodeId`; if it has a ref in the same document it **keeps it**, else it takes `next_ref++`. The counter is never reset (`begin_snapshot` clears the map but keeps `next_ref`). A **loaderId change (navigation, replaced iframe document) discards the document's refs**; there is a small BFCache LRU (6) so back/forward restores refs. Tests: "same document should preserve refs", "replacement document must not reuse a ref for backend ID 42".
- Staged commit: build a new `RefMap` (`for_snapshot`) while the snapshot runs, commit atomically.
- Click failure semantics: fails (not silently succeeds) if target hidden/disabled/off-viewport/covered, with the covering element reported. Refs resolve via backendNodeId first, then role+name(+nth) fallback.

### Diff and observation
https://raw.githubusercontent.com/vercel-labs/agent-browser/main/cli/src/native/diff.rs and commands.mdx "Snapshot deltas"/"Post-action observations"
- `diff snapshot`: line-level text diff (Rust `similar::TextDiff::from_lines`, unified, 3 lines context) of the previous vs current snapshot in the session; returns counts (additions/removals/unchanged). Because refs are durable, unchanged lines stay identical and the diff is small.
- `snapshot --delta`: server keeps a **revision series per tab and option set**; reply is `full | unchanged | delta` where delta is `{baseRevision, revision, treeChange: {startLine, deleteCount, lines}, changes}`. URL change or large delta returns full.
- **`--observe`** on any acting command (click/fill/...) returns `data.observation` = the delta caused by that action, so the agent never needs a separate snapshot. In `batch` only the last page-changing command is observed; skipped (with reason) when a dialog is open.

### Tabs, background
`tab keep live|throttled|frozen` (commands.mdx): `live` holds Chrome **focus emulation** on the tab (`Emulation.setFocusEmulationEnabled`) so a background tab reports `visibilityState=visible` and `hasFocus()=true` and its timers run at full speed (measured 10 Hz vs 1 Hz); `frozen` pauses a background tab completely (`Page.setWebLifecycleState frozen`); the setting is per session and undone on session close. Caveat: pages can detect two tabs focused at once. `tab_binding.rs`: a session is bound to a CDP `targetId` persisted atomically (temp+rename, 0600, fsync); `--pin-tab` makes it strict (other session's tab -> `tab_locked`). Discarded tabs are "revived" and reported (`revived: true`); a tab blocked by a JS dialog is reported `dialogBlocked: true`.
- Borrow `live` for our background mode: it is what makes a background tab behave (timers, rAF-ish, `focus` events) without stealing focus. **(inference)** confirm in a spike that `Emulation.setFocusEmulationEnabled` works through `chrome.debugger`.

### Recorded flows
`cli/src/native/flow/` (`recorder.rs`, `replay.rs`, `template.rs`, `hosts.rs`): record a task once in the browser (HAR-like request capture), then **replay first-party API requests directly over HTTP**: telemetry paths (`/collect`, `/track`, `/beacon`...) are filtered, credential headers are never saved and are supplied at run time, parameters are templated into "slots". It is an API-extraction feature, not UI-step replay. Out of scope for v1; the idea worth keeping is "never persist credential headers".

### Security
https://raw.githubusercontent.com/vercel-labs/agent-browser/main/docs/content/docs/security.mdx and `policy.rs`
- `--content-boundaries`: wraps page-sourced output in `--- AGENT_BROWSER_PAGE_CONTENT nonce=<hex> origin=<origin> ---` ... `--- END_AGENT_BROWSER_PAGE_CONTENT nonce=<hex> ---` with a **per-process CSPRNG nonce**; JSON mode adds `_boundary:{nonce, origin}`. Best match for our "page text marked untrusted".
- `--allowed-domains "example.com,*.example.com"`: blocks navigations, sub-resources, WebSocket/EventSource, `sendBeacon`; disables WebRTC. **Refused with `--cdp`/`--auto-connect`/`--profile`** because pages may already be running before containment is installed; empty allowlist is an error (fail closed).
- Action policy JSON (`allow`/`deny`/`confirm` per action category such as eval, download, upload) and `--confirm-actions` with 60 s auto-deny; non-TTY auto-deny.
- Project-local config cannot enable dangerous keys (only a short allowlist of keys is honoured from `./agent-browser.json`).

### Avoid
- Its attach-mode gap: allowlist unsupported on attach. We must enforce in extension+broker for real-profile attach, using `Fetch.enable` patterns or `declarativeNetRequest` dynamic rules, and be honest about timing.
- Huge `actions.rs`/`mod.rs` (9k-23k lines).

---

## 4. Chrome DevTools MCP (ChromeDevTools/chrome-devtools-mcp)

License: **Apache-2.0** (https://raw.githubusercontent.com/ChromeDevTools/chrome-devtools-mcp/main/LICENSE).

### Connect
https://raw.githubusercontent.com/ChromeDevTools/chrome-devtools-mcp/main/src/config/browser-options.ts
- `--autoConnect`: "automatically connects to a browser (Chrome 144+) running locally from the user data directory identified by the `--channel` param (default stable). Requires the remote debugging server to be started via `chrome://inspect/#remote-debugging`." It reads `DevToolsActivePort` from the user-data dir. Chrome shows a per-connection permission prompt. This is the sanctioned path to the default profile since Chrome 136 blocked `--remote-debugging-port` on the default profile; it needs a human click, so it is a poor fit for voice-driven use. Our extension + `chrome.debugger` route avoids it.
- `--browserUrl http://127.0.0.1:9222`, `--wsEndpoint`, `--isolated`, `--userDataDir`, `--channel`.
- **Slim mode** `--slim` (docs/slim-tool-reference.md): exposes only 3 tools: `navigate(url)`, `evaluate(script)`, `screenshot`. A separate `SlimMcpResponse.ts`. Lesson: tool-count/schema size is a first-class cost; offer a small tool tier. **(inference)** For a voice assistant, we want a "core" set (~8 tools) by default, and the rest opt-in.

### Snapshot and uids
https://raw.githubusercontent.com/ChromeDevTools/chrome-devtools-mcp/main/src/TextSnapshot.ts
- Puppeteer `page.accessibility.snapshot({interestingOnly: !verbose})` (CDP AX tree) with a 10 s timeout and a helpful error on timeout. `verbose` flag returns the uninteresting nodes too.
- uid = `${snapshotId}_${idCounter}` (e.g. `3_17`), `snapshotId` increments per snapshot. **Reuse rule**: map `uniqueBackendNodeIdToMcpId` keyed by `${loaderId}_${backendNodeId}`; if present in the page's map the old uid is kept, else a new `snapshotId_n` is minted. Same idea as agent-browser durable refs (loader-scoped backendNodeId). The prefix `snapshotId_` also tells the model/debugger which snapshot a uid came from (stale-uid detection).
- Nodes without `backendNodeId` (synthesized text children) get descendants collected via `DOM.describeNode` to avoid repeated parent text.

### Settling (`WaitForHelper`)
https://raw.githubusercontent.com/ChromeDevTools/chrome-devtools-mcp/main/src/utils/WaitForHelper.ts
`waitForEventsAfterAction(action, {timeout, waitForStableDom, expectNavigationIn, handleDialog})`:
1. Before the action, listen for `dialog`, `popup`, `framenavigatednewdocument`, `Page.frameStartedNavigating` and `Page.frameRequestedNavigation` (main frame only; same-document navigations ignored).
2. Run the action; wait up to `expectNavigationIn` (100 ms x CPU multiplier) for a navigation to start; if it does, wait for it (3000 ms x network multiplier).
3. Then wait for the **DOM to be stable**: inject a `MutationObserver` (childList, subtree, attributes) with a debounce timer of 100 ms; resolve when quiet, hard cap 3000 ms. The setup is itself raced against the timeout because an open dialog pauses the renderer and would hang `evaluate` for the 180 s protocol timeout.
4. If a dialog opens and no `handleDialog` policy was given, **abort the wait with "Action interrupted by a dialog"** (so the agent learns about the dialog instead of hanging). Newly opened popups are collected and reported.
5. Timeouts are scaled by CPU/network multipliers (user-configurable for slow machines).
- Borrow: this ordering (navigation expected? -> wait load -> DOM stable via MutationObserver -> report new pages/dialogs). Cheaper and more deterministic than Playwright's 500 ms sleeps. In an extension, inject the observer via `Runtime.evaluate` and tear down in `finally`.

### Avoid
- Puppeteer dependency (we speak raw CDP via `chrome.debugger` in the extension).
- Verbose AX nodes by default.
- Remote-debugging-port and `autoConnect` as the main path (prompts, default profile limits).

---

## 5. mcp-chrome (hangwin/mcp-chrome)

License: **MIT** (https://raw.githubusercontent.com/hangwin/mcp-chrome/master/LICENSE, "Copyright (c) 2024 hangye").

### Architecture
README https://raw.githubusercontent.com/hangwin/mcp-chrome/master/README.md , https://raw.githubusercontent.com/hangwin/mcp-chrome/master/app/native-server/src/native-messaging-host.ts
- Chrome extension (WXT, Vue) + Node "native-server" (`mcp-chrome-bridge`). Chrome starts the native host via native messaging (`readUInt32LE` length-prefixed JSON on stdin/stdout; messages `start`/`stop`/`ping_from_extension`). On `start` the host launches a **Fastify HTTP server on `127.0.0.1:12306`** serving MCP over Streamable HTTP (`/mcp`) or a stdio shim (`mcp-server-stdio.js`). MCP requests are relayed through the native messaging pipe to the extension and back (request/response with uuid correlation).
- Tools use `chrome.*` APIs plus content scripts (`inject-scripts/*.js`: `accessibility-tree-helper.js`, `click-helper.js`, `fill-helper.js`, `dom-observer.js`, `element-marker.js`). It prefers DOM/content-script interaction over CDP input.
- Weak points: CORS allow-list on a localhost HTTP server (browser pages can talk to it; mitigated only by the CORS pattern), Node runtime + global npm install, heavy features.

### Snapshot
`read-page.ts` asks a content script (`GENERATE_ACCESSIBILITY_TREE`) for a tree filtered `interactive` or all; `accessibility-tree-helper.js` assigns `ref_<n>` using **`window.__claudeRefCounter` + `window.__claudeElementMap[refId] = new WeakRef(el)`**, reusing an existing ref if the same element is already in the map (linear scan), map capped at `REF_MAP_LIMIT = 1000`. `refId` can scope a subtree; "refs are frame-local and may expire" so no fallback on miss. Tree is a DOM walk, so it needs an isolated-world content script per frame and cannot see closed shadow roots or cross-origin iframes without per-frame injection.

### Search across tabs and history
- **Tabs content: semantic.** `search_tabs_content` (`vector-search.ts`): in-extension vector DB (`vector-database.ts`) using **hnswlib-wasm** persisted in IndexedDB, embeddings by **`@xenova/transformers` ONNX model, default `multilingual-e5-small`** (downloaded from huggingface.co on first use, cached via a `ModelCacheManager`), run in the extension (WASM SIMD). Content indexed by chunk with `semanticScore` per result. Heavy: model download, memory, privacy surface.
- **History: not semantic.** `chrome_history` (`history.ts`) is `chrome.history.search({text, startTime, endTime, maxResults, ...})` with friendly time parsing (`today`, `yesterday`, `3 days ago`, ISO), default 100 results, optional `excludeCurrentTabs`. Bookmarks use `chrome.bookmarks.search`.
- Our take **(inference)**: do not ship an embedding model. For "which tab was I reading about X", use `chrome.tabs.query` + title/URL substring/BM25 over cached page text that we extract on demand (or on `tabs.onUpdated` complete, bounded), kept in the Rust broker (e.g. `tantivy` or a tiny inverted index) and `chrome.history.search` for history. Add semantic reranking only if users ask.

### Avoid
- HTTP MCP on a TCP port; global state on `window` (`__claudeElementMap` is page-visible and spoofable by pages); linear WeakRef scan; model downloads at runtime.

---

## 6. WebMCP (webmachinelearning/webmcp, `navigator.modelContext`)

License of the spec repo: README/LICENSE says reports are under the **W3C Software and Document License** (2023); GitHub detects `NOASSERTION` (no SPDX id). We would not copy spec text, only implement the API shape (https://raw.githubusercontent.com/webmachinelearning/webmcp/main/LICENSE.md).

### Status (as of this research; verify on chromestatus before relying)
- Spec is a Web Machine Learning CG incubation ("experimental" marker in README). Page-side API: sites call `registerTool({name, description, inputSchema, execute, annotations})`; an agent lists and executes them. https://raw.githubusercontent.com/webmachinelearning/webmcp/main/README.md , status table https://raw.githubusercontent.com/webmachinelearning/webmcp/main/implementation-status.md
- **Chrome**: Origin Trial live from Chrome 149 (implementation-status.md); local testing with `chrome://flags/#enable-webmcp-testing`; developer trial from 146. Blink Intent to Experiment (May 2026) approved OT for M149-156 with an **estimated ship of M157**; TAG review still pending at that time. Edge: OT in Edge 150. Firefox: pref-gated (`dom.modelcontext.enabled`), Bugzilla open. Safari/WebKit: standards position only, not implemented. Brave: only in Leo chat, version-gated. (Sources: the implementation-status file above and the blink-dev thread https://groups.google.com/a/chromium.org/g/blink-dev/c/gmYffo5WOE8 ; I could not independently confirm which Chrome version is stable today, nor whether M157 shipped.)
- Entry point differs by engine: Playwright's injected script uses `document.modelContext ?? navigator.modelContext` (https://raw.githubusercontent.com/microsoft/playwright/main/packages/injected/src/webMCP.ts), and handles `getTools()`, `executeTool(tool, input)` (Chromium before 155 wants `JSON.stringify(input)`) and `invokeTool(name, input)`. The W3C polyfill `@w3c/webmcp-polyfill` provides `document.modelContext`.
- Playwright treats tool names, descriptions, schemas and results as **untrusted page input** (docs/src/api/class-webmcp.md) and exposes `annotations: {readOnly, untrustedContent, consequential}`.
- Adoption in agents: Playwright MCP (1.64) lists page tools in the snapshot response; agent-browser has a `webmcp` command; Open Browser Use implements `webmcp_list_tools`/`webmcp_invoke_tool` with a MAIN-world + ISOLATED-world content-script pair, an optional polyfill for pages that register early, and a **snapshot `registration_id`** that invocations must echo (stale tool protection) (https://raw.githubusercontent.com/iFurySt/open-browser-use/main/docs/exec-plans/completed/2026-09-03-webmcp-parity.md).

### Recommendation
Worth a **thin, optional, v1.1 feature, not a v1 dependency**: it is still an origin-trial/flag feature with near-zero real-site adoption, while our core value (real logged-in browsing) works on every site today. Design so it slots in later: (1) keep a `page_tools` capability in the tab info; (2) a MAIN-world `document_start` content script that reads `document.modelContext`; (3) list/invoke over the existing socket with a `registration_id`; (4) treat results as untrusted, honour `consequential` by requiring confirmation, subject to the same allow/block site lists. Do not inject the polyfill by default (it changes page behaviour and fingerprint).

---

## 7. Open Browser Use (iFurySt/open-browser-use)

License: **MIT** (https://raw.githubusercontent.com/iFurySt/open-browser-use/main/LICENSE, "Copyright (c) 2026 Leo"). Closest architectural sibling to our plan (MV3 extension + native host binary in Go + Unix socket), so read it closely. Docs: https://raw.githubusercontent.com/iFurySt/open-browser-use/main/docs/ARCHITECTURE.md (Chinese), https://raw.githubusercontent.com/iFurySt/open-browser-use/main/skills/open-browser-use/references/sdk-and-protocol.md

- **Topology**: `SDK/CLI/MCP -> /tmp/open-browser-use/<uuid>.sock -> native host (Go) -> Chrome native messaging stdio -> MV3 service worker -> chrome.tabs/debugger/history/tabGroups/downloads`. Native host name `com.ifuryst.open_browser_use.extension` (lowercase, digits, `_`, `.` only; hyphens are rejected by `connectNative`).
- **Native host mode detection**: Chrome starts the binary with the caller's `chrome-extension://<id>/` origin as argv[1] (Windows: `--parent-window=<handle>`); the CLI treats that as host mode and bypasses the CLI parser. Same trick works for single-binary `abu`.
- **Socket naming/discovery**: one socket per host process `<dir>/<uuid>.sock`; `<dir>/active.json` records the newest active socket for the fast path. CLI self-heals: if `active.json` is missing/stale it scans `*.sock` by mtime, pings, removes dead ones, and repairs the registry. CLI waits for the JSON-RPC response with the matching request `id` and skips interleaved `heartbeat`/CDP-event notifications. **(inference)** On Linux prefer `$XDG_RUNTIME_DIR/abu/` (0700) over `/tmp` for permissions.
- **Multi-browser/profile**: `profiles` scans known user-data roots (Chrome Stable, Beta, BitBrowser), finds profiles with the extension installed (CRX and unpacked), and reads display names from `Local State -> profile.info_cache`. For connected ones, CLI calls `getInfo` on each socket and maps `metadata.extensionInstanceId` back to browser+profile. Selectors `--browser <id|displayName|instance>` and `--profile <dir|displayName>`; with an explicit selector it always scans sockets rather than trusting `active.json`. Plan: https://raw.githubusercontent.com/iFurySt/open-browser-use/main/docs/exec-plans/active/2026-05-14-multi-browser-selection.md . Weakness: identity is inferred on the CLI side by instance id, no account email.
- **Sessions as tab groups**: each session owns one Chrome tab group (default title `Task - OBU`; the runtime renames via `name-session` to `<short task> - OBU`). Session state (group id, tab origins, title, logical active tab) is persisted in `chrome.storage.local` so MV3 worker restarts recover. Duplicate same-named groups (session restore) are merged by `chrome.tabGroups.query` per window.
- **`claim-tab`** (`claimUserTab`): the agent lists `user-tabs` (existing tabs of the user, with title/URL/recency/group), picks one by visible evidence, and claims it into the session (moves it into the session group, attaches). "Never invent or reuse stale tab ids."
- **`finalize-tabs`**: called once, as the last browser action of a turn, with `--keep '[{tabId, status}]'`. Default is to close every tab the session opened; kept tabs are `deliverable` (user-facing result, moved to a shared `✅ Open Browser Use` group) or `handoff` (task unfinished, waiting for login/CAPTCHA/payment, stays in the task group).
- **`turn-ended`**: tells the extension the control period ended, so it clears the active-session state (and so download notifications only fire while a session is active); it also drives debugger detach. **(inference on detach: the doc names `attach`/`detach`/`turnEnded` but I did not read the extension source.)**
- **Events**: `onCDPEvent`, `onDownloadChange` (from `chrome.downloads`), cursor-arrival event for `moveMouse`; file chooser via `Page.setInterceptFileChooserDialog` + `wait-file-chooser` -> `set-file-chooser-files`; `waitForDownload`/`downloadPath`; clipboard read/write helpers.
- **CLI niceties**: `run` executes a line-oriented action plan in one session with default-tab carry-over (`open-tab`/`claim-tab` set it); `call` raw JSON-RPC; `mcp` stdio server.
- **Avoid**: exposing raw `cdp` as the main agent surface (no snapshot, no refs, no site policy); `/tmp` sockets; no per-site allow/block (explicitly excluded in their WebMCP plan); identity without email; Go-per-OS-registry complexity is Windows only, skip.

---

## AX tree via CDP vs DOM walk: what the evidence says

| | CDP `Accessibility.getFullAXTree` | DOM walk in content/injected script |
|---|---|---|
| Used by | agent-browser, Playwriter, DevTools MCP (via Puppeteer) | Playwright MCP, mcp-chrome |
| Pros | Real browser semantics (name computation, roles, hidden/ignored, `aria-*`, shadow DOM pierced, out-of-process iframes through their own sessions); `backendDOMNodeId` gives a **stable handle with no page-visible marks**; works with `chrome.debugger` we already hold; nothing injected into the page | Can add visibility, `cursor:pointer`, pointer-events and box info cheaply; element identity by object (expando/WeakRef) |
| Cons | Misses clickable divs without roles (agent-browser patches with a cursor-interactive pass); large payload on big pages; needs `DOM.getBoxModel`/`DOMSnapshot` for geometry; AX tree must be enabled (first call is slow) | Re-implements role/name computation (Playwright ships thousands of lines); per-frame injection, closed shadow roots and cross-origin iframes are awkward; page-visible globals/expandos (mcp-chrome `window.__claudeElementMap`) |

**Conclusion for us:** build the snapshot from **`Accessibility.getFullAXTree`** (per frame/OOPIF session) joined with a small amount of DOM data, as agent-browser does. Two cheap supplements: (a) a one-shot `Runtime.evaluate`/`DOMSnapshot.captureSnapshot` pass for cursor-pointer / onclick elements the AX tree lacks and for paint order (modal scoping, covered-element check), (b) `DOM.getContentQuads`/`getBoxModel` only for elements shown in screenshots or for click point computation.

**Stable-ref algorithm to implement** (note: we do *not* adopt step 4's role+name fallback; a gone node is `stale_ref`, see decision 0004) (converges across agent-browser, DevTools MCP, Playwright):
1. Key = `(targetId, frameId, loaderId, backendNodeId)`; value = ref string. Counter is per tab and monotonic, never reset in a session.
2. New snapshot: for each emitted node, reuse the ref if the key exists, else mint `e<n>`. If `loaderId` changes, drop that document's map (navigation); keep a small LRU for BFCache restores (agent-browser keeps 6).
3. Add Playwright's guard: if the node's role or accessible name changed since the ref was issued, mint a new ref (prevents "same ref, different meaning"). Disambiguate duplicates with `nth`.
4. Store `{role, name, nth, backendNodeId, frameId, loaderId}` per ref for resolution; resolve by backendNodeId first (`DOM.resolveNode`), then role+name(+nth) fallback, and fail loudly with a "snapshot stale" error and a fresh diff otherwise.
5. Include a snapshot revision id in replies (DevTools MCP puts it in the uid; agent-browser uses `baseRevision/revision`) so the broker can detect stale references.

---

## What we take (ranked)

1. **Snapshot = CDP `Accessibility.getFullAXTree` + loader-scoped backendNodeId refs** (agent-browser `RefMap`, DevTools MCP uid map): interactive-only by default, `[ref=e12]` text lines, cursor-interactive supplement, topmost-modal scoping by paint order, iframes inlined with frame context. Add Playwright's role+name change guard. License-wise: re-implement from the described algorithm; Apache-2.0 sources require attribution/NOTICE if code is copied.
2. **Diff returned by every action** (agent-browser `--observe` + `snapshot --delta`): broker keeps a per-tab revision series; reply `full | unchanged | delta{baseRevision, revision, startLine, deleteCount, lines}`; line diff in Rust (`similar`). Dialog/popup/navigation events are reported alongside, not hidden.
3. **Extension as a CDP facade with an ownership table** (Playwright `ClientSession`/`TabRegistry`/`cdpPolicy`): one owner per tab, refuse browser-wide methods (cookie/permission mutation, `Target.attachToTarget`), keep `Page.bringToFront`/`Target.activateTarget` as no-ops in background mode, create tabs `active:false`, treat `target_closed` detaches with a rate-limited re-attach, and design for MV3 worker death (20 s keepalive, listeners only while a session is open, session state in `chrome.storage.session`).
4. **Identity**: extension reports `chrome.identity.getProfileUserInfo` email (needs `identity`+`identity.email`) and UA brand (Playwriter); the Rust host reads profile folder/name/email from the parent process cmdline and `Local State -> profile.info_cache` (OBU); broker keys connections by `(browser, user-data-dir, profile dir, installId)` and always routes by explicit selector, never "most recent". Expect empty emails on non-signed-in Chromium builds and report that honestly.
5. **Session = tab group + finalize/turn-ended protocol** (OBU, Playwright groups): group per session with serial group-mutation queue and 1.5 s retry; `claim-tab` for user tabs; `finalize-tabs` with `deliverable`/`handoff`; `turn-ended` detaches the debugger and clears badges. For `--app` windows (no tab groups, like Playwright's popup-window limitation) track membership in our own table keyed by `windowId`, show it only in the TUI/CLI, and mark controlled tabs with the action badge instead.
6. **Settle algorithm** from DevTools MCP `WaitForHelper`: expect navigation within ~100 ms -> wait for load -> MutationObserver quiet for ~100 ms (cap 3 s) -> abort on dialog with an explicit "interrupted by dialog" result; combine with Playwright's request tracking for xhr/fetch completion (cap 5 s).
7. **Safety**: agent-browser's content boundary markers with per-process nonce and `_boundary` metadata for all page-derived text (snapshot, tab titles, history titles, WebMCP results); Playwright's secrets redaction on every outbound string; allow/block lists enforced in extension+broker with fail-closed empty lists, redirects included (Playwright's docs admit theirs does not cover redirects), plus agent-browser's action policy/confirm categories (eval, download, upload) with timed auto-deny.
8. **Background mode** = `--background` semantics (no activate/focus) + agent-browser `tab keep live` (`Emulation.setFocusEmulationEnabled`) so background tabs still run timers; optional `frozen` for idle controlled tabs. Verify focus emulation through `chrome.debugger` in a spike.
9. **Labelled screenshots** (Playwriter pipeline): AX refs -> `DOM.getBoxModel` quads -> greedy non-overlapping labels above top-left, role-coloured, same ref text as the snapshot; prefer drawing in Rust on the PNG so the page is never mutated.
10. **Small default tool surface** (DevTools MCP slim mode): ~8 core tools by default, others opt-in; keep tool descriptions short for voice latency.
11. **Search**: `chrome.tabs.query` + `chrome.history.search` (mcp-chrome's actual history implementation, with friendly time parsing) and a lexical index in the broker; skip embeddings.
12. **WebMCP**: defer to v1.1 behind a capability flag (OT in Chrome 149-156, planned M157, not confirmed shipped); when added, follow OBU's `registration_id` and Playwright's "page-provided = untrusted" rules.
13. **Avoid**: remote-debugging-port / `--autoConnect` as primary path (prompts, default-profile block), localhost HTTP MCP with CORS (mcp-chrome), page-visible globals for refs, arbitrary-JS execute tool, raw-CDP-only surface (OBU), embedded embedding models, allow-lists documented as "not a boundary".
