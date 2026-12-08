# Progress

Phase 1 of auren-browser-use (`abu`): the browser layer for Auren, replacing Open Browser Use.

## Milestones

| | Milestone | State |
|---|---|---|
| M0 | Research, architecture, protocol (Codex xhigh on the design) | done |
| M1 | `abu host`, socket broker, identity | done: 11 unit + 12 integration tests pass; Codex findings handled |
| M2 | Extension: connection, identity, tabs incl. app windows, debugger, events | built and e2e-tested (incl. headed app window); Codex review pending |
| M3 | Actions, snapshot and diff, read-back checks | built (Opus subagent), verified by me: 16 e2e tests pass; Codex review pending |
| M4 | CLI and MCP | built (Sonnet subagent); 17 unit + 7 CLI + 12 host tests pass; verified live against Chromium by me; Codex review pending |
| M5 | TUI setup and status | |
| M6 | Python client, docs/auren-migration.md | |
| M7 | End-to-end tests in throwaway Chromium, final Codex security review | |

## Decisions

See docs/decisions/. Summary:
- 0001 profile identity by a nonce in extension storage (E1 proved it).
- 0002 ownership kept by the extension, no tab groups (they fail in app windows, E2).
- 0003 one socket per host, named by identity, flock per identity; no central daemon.
- 0004 AX-tree snapshots, durable refs, no fuzzy fallback.
- 0005 plain threads, hand-rolled MCP.
- 0006 pinned extension ID, unpacked, embedded in the binary.
- 0007 public repo (owner's instruction overrides the brief), MIT.
- 0008 cross-site iframes listed, not read, in Phase 1.
- 0009 trust boundary is the user's uid.

## Open questions (for the owner)

- Uploads are off until `upload_dirs` names a folder (Codex M0 #6). Is `~/Downloads` an acceptable default for Auren?
- Chrome-branded builds ignore `--load-extension`; the user installs the unpacked extension once per profile by hand.

## Codex review log

### M0 design review (xhigh), 28 findings

Fixed in the design (architecture.md, protocol.md, ADRs):
- #1 confirmation checks: `expect` guards on every input method + `page.inspect` (Auren's label_of/field_of/value_of/same_box).
- #2 refs across worker restarts: per-tab ref counter persisted in `storage.session`; role/name re-checked at action time; research note contradicting ADR 0004 corrected.
- #3 concurrent input: per-tab action queue held from checks to observation.
- #4 ambiguous timeouts: `applied: no|yes|unknown` on acting errors; clients never auto-retry unless `no`.
- #5 escape hatches: `page.eval`, coordinate and script clicks are for trusted code; not offered over MCP; `input.press` can be bound to a field.
- #6 uploads: only from `upload_dirs` (default none).
- #7 site policy: frame URL checked too, http/https/about:blank only, fail closed until policy arrives; documented as not network containment.
- #8 untrusted text: names JSON-quoted in snapshots, error messages carry no page text (page details in `error.data`), MCP defuses look-alike tags.
- #9 ownership conflicts: `held_by_other`, idempotent claims, `opened_by` provenance.
- #10 `turn.end` is a barrier: drains the session's queues, detaches every tab attached in the turn, heartbeats don't reset idle.
- #11 secrets: password values never returned.
- #12 trust boundary documented (ADR 0009); socket dir ownership/symlink checks.
- #13 LevelDB block split: retry with a fresh nonce, 3 times; still fail closed.
- #14 identity naming: 16-hex digest for non-default data dirs; full identity in sidecar and `hello`.
- #15 socket replacement: flock per identity, inode + instance checks on cleanup (ADR 0003 updated).
- #16 diffs: baseline per (session, tab) with options and revisions; every acting call returns an observation.
- #17 settling rules defined; `seq` on events; SPA navigations (`same_document`).
- #20 click watcher in an isolated world; delivery reported apart from outcome.
- #21 typing/press contracts (append semantics, field-bound presses, honest newline wording).
- #22 dialog and chooser ids; interception armed on attach; late answers are `stale_ref`.
- #23 downloads attributed through `input.click {expect_download}`, ambiguity reported.
- #24 no normal window → unfocused new window, `focus_may_move`; page-opened tabs held by the session.
- #25 user cancel → `user_cancelled` until `turn.end`; DevTools/other extension → `debugger_busy`.
- #26 limits: connections, in-flight requests, 1 MiB requests, event queues, AX node cap, screenshot size.
- #27 screenshot labels drawn on the image in the extension, not in the page.

Deferred or skipped:
- #18, #19 OOPIFs: deferred to Phase 2 (ADR 0008): listed as cross-site iframes, not read.
- #4 operation ids with duplicate suppression: skipped; the `applied` outcome plus "never auto-retry" covers Auren, which retries nothing that acted.
- #28 drop the TUI: skipped, it's a Phase 1 must-have. MCP stays hand-rolled but pinned to one protocol revision with tests.

## Findings while building

- Chromium rewrites its process title: `/proc/<pid>/cmdline` is one space-joined string, so `--user-data-dir` is
  parsed from either form, shortened at spaces until it names a real folder (`identity::user_data_dir_flag`).
- With `--load-extension`, "Allow access to file URLs" reads as on; a Load-unpacked install starts with it off.

## Known gaps after M3 (from the implementer, checked)

- Refs surviving a real service-worker restart isn't tested (the harness can't restart the worker without reloading the extension).
- The clickable pass finds `cursor: pointer` and `onclick` only; `addEventListener` handlers without a pointer cursor are missed.
- No modal scoping in snapshots.
- Isolated-world handles are never pruned (small).

## Next step

Handle Codex's M2+M3 findings; Codex review of M4; then M5 (TUI).
