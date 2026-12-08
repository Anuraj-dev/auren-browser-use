# 0008: Cross-site iframes are listed, not read, in Phase 1

Date: 2026-12-08. Status: accepted.

**Context.** Reading and clicking inside out-of-process iframes needs recursive `Target.setAutoAttach` on
every child session, a frame/target/session map kept through process swaps, and coordinate transforms
through each frame's ancestry for input (Codex M0 #18, #19). Auren's flows today (chats, mail, docs, Drive,
web apps) work in the top document and same-process frames.

**Decision.** Snapshots show a cross-site iframe as `iframe "<origin>" [cross-site, not read]`. Same-process
frames are read and acted on. OOPIF support is Phase 2.

**Consequences.** Embedded payment forms, some captchas and third-party widgets can't be driven. That is also
the safer default for payment fields.
