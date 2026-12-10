# 0010: Tabs a page opens are held as claimed

Date: 2026-12-10. Status: accepted. Refines 0002.

**Context.** A tab opened by a page in a tab a session holds (`target=_blank`, `window.open`) was held as
`opened`, which is the state that lets `tabs.close` close it. But abu didn't open it: a page did, and when the
holding tab is a claimed one, that page is the user's own. An agent could close a tab the user's page had just
opened, against the rule that abu never closes a user's tab. The same flow had to keep working for an agent
that clicks a link and wants to read the popup.

**Decision.** `adopt` holds such a tab as `claimed`, by the same session as the tab that opened it. Nothing
else changes: the `tab.opened` event is still sent, the session can act in the tab, and `tabs.release` lets go
of it. `tabs.close` on it is `not_opened`, like any claimed tab. Only tabs `tabs.open` made are `opened`.

**Why not a new field.** `held.how` keeps the two values clients already know, `held` keeps its shape, and the
existing close rule ("only `opened` tabs") needs no second condition. A field like `held.by: "page"` would make
every client learn when a tab counts as closable; `claimed` already means "usable, not abu's to close".

**Consequences.** A tab a page opens from a tab abu itself opened can't be closed through abu either, though it
would be safe: the cost of not telling the two apart is one `release` for an agent that wanted to tidy up. The
user closes it, or the page does (`window.close()`). Clients that closed page-opened tabs on seeing
`how: "opened"` get `not_opened` now. Auren closes only tabs it opened with `tabs.open` itself, so it is not
affected. `opened_by` is not set on these tabs, as it isn't on claimed ones.
