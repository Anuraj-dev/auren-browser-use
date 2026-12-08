# 0005: Plain threads in Rust, and a hand-rolled MCP server

Date: 2026-12-08. Status: accepted.

**Context.** The target laptop has 2 cores and 7.5 GB RAM; build time and memory matter. `abu host` handles
one stdio pipe and a few sockets.

**Decision.** No async runtime: std threads and blocking I/O. MCP over stdio is JSON-RPC with three methods
that matter (`initialize`, `tools/list`, `tools/call`); we write it directly instead of pulling an SDK and
tokio.

**Consequences.** Fewer dependencies and faster builds. If MCP grows (resources, sampling), revisit.
