# 0001: Identify the profile by a nonce in extension storage

Date: 2026-12-08. Status: accepted.

**Context.** A native host isn't told which profile started it (argv is the host path and the caller origin).
OBU-based Auren guesses from a long-lived instance id in extension storage, the parent process and "storage
changed last", ~700 lines, and still mislabels copied profiles.

**Decision.** The host takes the browser and user-data-dir from its parent process, sends a fresh random
nonce, the extension writes it to `chrome.storage.local`, and the host finds the single profile folder under
that user-data-dir whose `Local Extension Settings/<id>/` holds it. Names and email come from `Local State`.
Zero or several matches is an error shown to the user, never a guess.

**Evidence.** Experiment E1 (docs/research/experiments.md): found in 3 ms, correct for two profiles.

**Consequences.** Depends on Chrome storing `storage.local` as LevelDB in that folder (true for all Chromium
browsers we target). Needs read access to the profile folder (macOS: the host runs as the browser's child,
so it has the browser's access).
