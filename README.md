# auren-browser-use

The browser layer for [Auren](https://github.com/kvm404/auren), a voice desktop assistant. It lets Auren and
the team's other agents work in the user's real, logged-in Chromium browsers: Chrome, Chromium, Brave, Helium,
Vivaldi and Edge, several browsers and profiles at once, in normal tabs and in web-app (`--app`) windows.

Two pieces:

- **an MV3 extension** (`extension/`) that does the page work through `chrome.debugger`: accessibility
  snapshots with stable element refs, real mouse and keyboard input with read-back checks, a diff after every
  action, dialogs, uploads, downloads, screenshots, and pushed events;
- **one Rust binary, `abu`**: the native messaging host the extension starts (one per browser profile, on its
  own Unix socket), a CLI, an MCP server for agents, and a setup/status TUI.

Auren talks to the sockets directly with the stdlib-only Python client in `python/abu_client.py`.

Status: Phase 1 (Linux). See [PROGRESS.md](PROGRESS.md).

## Build

Needs Rust and Node (Node only to build the extension).

```sh
(cd extension && npm install && node build.mjs)   # extension/dist, embedded into abu
cargo build --release
```

## Set up a browser

```sh
abu                 # the TUI: what's installed, what's connected, what's missing and how to fix it
abu setup brave     # or: let every installed browser start abu
abu doctor          # the same status as text; exit code 0 when a profile is connected and nothing is wrong
```

`abu setup` registers `abu` as a native messaging host with the browser and unpacks the extension to
`~/.local/share/abu/extension`. Then, once per browser profile:

1. open `chrome://extensions` and turn on **Developer mode**;
2. **Load unpacked** and choose `~/.local/share/abu/extension`;
3. in the extension's **Details**, turn on **Allow access to file URLs** (only needed for uploads).

The extension connects by itself from then on. The extension's ID is fixed by the key in its manifest, so the
same setup works on every machine.

## Use it

```sh
abu ls                                   # connected profiles: key, browser, profile, account email
abu -b brave -p Work open https://example.com
abu snapshot 1234 -i                     # interactive elements with refs (e3, e12, ...)
abu type 1234 e3 "invoices" --submit     # real typing, read back, Enter only if the field holds the text
abu click 1234 e12                       # real click; prints what changed on the page
abu end-turn                             # detach the debugger so the "started debugging" bar goes
```

Tabs belong to a **session** (`-s`, default `cli`): a session can act only in tabs it opened or claimed
(`abu claim <tab>`, which also works for tabs in app windows), and it can close only tabs it opened. abu never
closes a user's tab.

### For agents (MCP)

```json
{"mcpServers": {"abu": {"command": "abu", "args": ["mcp"]}}}
```

In Claude Code: `claude mcp add abu -s user -- abu mcp`.

The MCP server offers tabs, navigation, snapshots (whole, scoped to one element, or just the lines with some
text), waiting for text, clicks, typing, keys, scrolling, selects, hover, drag and drop, dialogs, uploads and
screenshots, and wraps everything that comes from a page as untrusted data. It doesn't offer running page
scripts, coordinate clicks (unless `mcp_coordinates = true` in config.toml) or raw protocol calls.

### From Python

```python
from abu_client import connect, connections
for h in connections():
    print(h.key, h.label())
b = connect(browser="brave", profile="Work", session="auren")
tab = b.call("tabs.open", url="https://example.com")["tab"]
print(b.call("page.snapshot", tab=tab, interactive=True)["snapshot"])
```

## Safety

- Sockets live in `$XDG_RUNTIME_DIR/abu` (0700, sockets 0600, peer uid checked). Nothing listens on the network.
- Site lists in `~/.config/abu/config.toml`: `block = ["bank.com"]`, `allow = [...]`; `upload_dirs` names the
  folders files may be uploaded from (none by default, so uploads are off).
- Page text is marked untrusted; password values are never returned; guarded actions (`expect`) re-check the
  page right before the input is sent.
- The trust boundary is your user account: abu protects against web pages and misled agents, not against
  other programs already running as you ([decision 0009](docs/decisions/0009-trust-boundary.md)).

## Docs

- [docs/architecture.md](docs/architecture.md): the pieces, identity, ownership, page model, safety, limits
- [docs/protocol.md](docs/protocol.md): every method, error and event
- [docs/decisions/](docs/decisions/): why it is built this way
- [docs/research/](docs/research/): prior art, Chromium platform facts, experiments
- [docs/auren-migration.md](docs/auren-migration.md): how Auren's Open Browser Use calls map to abu

## Tests

```sh
cargo test -j2                                    # unit, host and CLI tests (fake extension)
python3 -m unittest discover -s tests/e2e -v      # end to end in a throwaway Chromium
```

The end-to-end tests run Chromium on a temporary profile with HOME and every XDG folder redirected; they never
touch your browsers.

## Licence

MIT.
