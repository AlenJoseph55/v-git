# Contributing to v-git

Thank you for your interest in contributing to v-git!

## Development Setup

1. Install **Rust** (`rustup.rs`) and **Python 3.9+** (for running the E2E CLI test suite).
2. Clone the repo and build:
   ```bash
   cargo build
   ```
3. Run all checks before submitting a PR:
   ```bash
   cargo fmt --check
   cargo clippy --all-targets -- -D warnings
   cargo test
   python3 -m unittest discover -s tests -p "test_*.py"
   ```

## Adding a New NLE Adapter

To add support for another video editor (e.g., Premiere Pro, Final Cut Pro, Shotcut):

1. Add a Rust module under `crates/vit-core/src/<nle_name>.rs` that:
   - Parses the NLE's project/timeline into `Snapshot` (matching [`schemas/snapshot.schema.json`](schemas/snapshot.schema.json)).
   - Preserves and restores the NLE's native project/timeline file as a commit sidecar so checkouts remain lossless for untracked properties (color grades, audio effects, transitions).
2. Wire the adapter name in `crates/vit-core/src/main.rs` (`run_adapter_commit` and `Checkout`) and `crates/vit-core/src/server.rs`.
3. Add Rust unit tests and E2E tests in `tests/`.
