# VIT (Video Version Control)

Git for video editors. Built for non-destructive, branching video edits with an immutable media vault, snapshot-as-truth versioning, and DaVinci Resolve Studio integration.

## Architecture

- **`crates/vit-core/`**: Rust core engine (`vit` CLI). Manages the `.vit` repository, immutable media vault, snapshot diffing, neighbor-anchored three-way merge, and branch management.
- **`adapter/davinci/`**: Python adapter for DaVinci Resolve Studio. Interacts with Resolve via its scripting API, exports/imports `.drt` sidecars, builds canonical snapshots, and rebuilds clip identity mappings.
- **`schemas/`**: Canonical JSON schemas for snapshots, derived operations, vault index, and adapter state.
- **`tests/`**: Integration test suites and mock DaVinci scripting environment for testing without an active Resolve instance.
