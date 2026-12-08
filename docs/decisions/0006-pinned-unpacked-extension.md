# 0006: A pinned extension ID, installed unpacked, shipped inside the binary

Date: 2026-12-08. Status: accepted for Phase 1.

**Context.** The native messaging manifest must name the extension ID in `allowed_origins`. The extension is
for our team only; the Web Store needs the owner and is out of Phase 1.

**Decision.** `manifest.json` carries a fixed `key`, so the ID is the same on every machine. The built
extension is embedded in `abu` and unpacked to `$XDG_DATA_HOME/abu/extension/` by setup; the user loads it
once with Developer mode → Load unpacked.

**Consequences.** One file to distribute. Chrome may show a "developer mode extensions" notice. Publishing
to the Web Store later keeps the same ID only if the store item uses the same key.
