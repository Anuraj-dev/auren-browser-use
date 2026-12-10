# 0002: Track tab ownership in the extension, not with tab groups

Date: 2026-12-08. Status: accepted.

**Context.** OBU makes a session a tab group. `chrome.tabs.group` fails in `--app` windows ("Grouping is not
supported by tabs in this window", experiment E2), so web apps like Discord and WhatsApp can't be used.

**Decision.** The extension keeps `tabId → {session, how: opened | claimed}` in `chrome.storage.session`.
Only `opened` tabs can be closed; claimed tabs are released. Tab groups are not used at all.

**Consequences.** Works in every window type. The user can't see which tabs are the agent's from the tab
strip; the TUI status screen and `abu tabs` show it. The record dies with the browser, like tab ids do.

See also 0010: a tab a page opens is held as claimed, not opened.
