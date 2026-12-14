# v-git — Version Control for Video Editors

**Git for video editors.** Branch alternate cuts, track timeline changes with semantic diffs, merge edits safely, and keep your raw footage untouched in an immutable media vault.

---

## Why v-git?

Video editors usually end up with `project_v1_final_FINAL_v2.kdenlive` because traditional version control (Git) cannot diff binary project files or handle 50 GB raw video assets.

v-git solves this by separating **raw media** from **timeline state**:
1. **Immutable Media Vault**: Raw video/audio files stay in place on disk (no duplication) and are fingerprinted with **BLAKE3**.
2. **Snapshots as Source of Truth**: Every commit stores a canonical JSON timeline snapshot (10–50 KB) alongside an NLE-native lossless sidecar (`.kdenlive`), so branch switching never loses grades, audio levels, or effects.
3. **Neighbor-Anchored Diff & 3-Way Merge**: Derived operations (`insert_clip`, `remove_clip`, `move_clip`, `trim_clip`, `split_clip`) anchor clips to their neighbors (`after: <uuid>`) instead of fragile array indices.

---

## Supported NLEs

| NLE | Status | Mechanism |
| :--- | :--- | :--- |
| **Kdenlive** (23.04+ / 24.x) | Supported | Direct MLT XML parsing + `.kdenlive` sidecar restore & auto-reload on macOS |

---

## Installation

### Prerequisites
- **Rust** (1.70+): [rustup.rs](https://rustup.rs/) *(only needed to build from source)*

### Build & Install `v-git`

`v-git` compiles into a **single standalone binary** (with the Kdenlive adapter and Web UI embedded) — no Python environment or external runtime required.

**Option 1: One-step install script**
```bash
git clone https://github.com/AlenJoseph55/v-git.git
cd v-git
chmod +x install.sh
./install.sh
```

**Option 2: Cargo install**
```bash
cargo install --path crates/vit-core
```

Make sure `~/.local/bin` (or `~/.cargo/bin`) is in your `PATH`:
```bash
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"
```

---

## Quick Start (Kdenlive)

1. **Initialize v-git in your video project directory** (auto-detects a single `*.kdenlive` file):
   ```bash
   cd /path/to/my-video-project
   v-git init
   ```
   *(Or explicitly: `v-git init --adapter kdenlive --project "my project.kdenlive"`)*

2. **Save your project in Kdenlive (`Cmd+S` / `Ctrl+S`) and commit**:
   ```bash
   v-git commit -m "Initial rough cut"
   ```

3. **Create and switch to an alternate cut branch**:
   ```bash
   v-git branch alt-cut
   v-git checkout alt-cut
   ```

4. **Make edits in Kdenlive, save, and commit on the branch**:
   ```bash
   v-git commit -m "Tightened intro and trimmed B-roll"
   ```

5. **Inspect semantic differences**:
   ```bash
   v-git diff
   v-git log
   ```

6. **Switch back to `main`**:
   ```bash
   v-git checkout main
   ```
   On macOS, if Kdenlive is open, `v-git checkout` gracefully closes Kdenlive, restores the `main` `.kdenlive` sidecar, and reopens the project automatically (pass `--no-reload` to skip restarting Kdenlive).

---

## CLI Reference

| Command | Description |
| :--- | :--- |
| `v-git init [path] [--adapter <name>] [--project <file>]` | Initialize `.v-git/` repository (auto-detects single `*.kdenlive`) |
| `v-git config <key> [value]` | Get or set `adapter`, `project_file`, `user_name` |
| `v-git vault add <file>` | Register a media asset in the BLAKE3 vault |
| `v-git vault hash <file>` | Compute the BLAKE3 hash of a file |
| `v-git vault verify [--full]` | Check all vault media paths/sizes (or `--full` to re-hash) |
| `v-git vault relink <old_prefix> <new_prefix>` | Update vault paths when footage moves to a new drive/folder |
| `v-git commit -m "<msg>"` | Commit current NLE state via configured adapter |
| `v-git branch [name]` | List branches or create a new branch |
| `v-git checkout <branch\|commit> [--force] [--no-reload] [--no-adapter]` | Switch branches and restore the NLE sidecar |
| `v-git diff [ref_a] [ref_b]` | Display derived neighbor-anchored timeline operations |
| `v-git merge <branch> [--strategy-sidecar <ours\|theirs>]` | Three-way merge `<branch>` into the current branch |
| `v-git serve [--port 7474] [--no-open]` | Launch the embedded local Web UI for visual timeline, branches, & diffs |
| `v-git log` | Show commit history for the current branch |
| `v-git status` | Show current branch and latest commit |

---

## Repository Structure

```text
v-git/
├── crates/vit-core/       # Rust core engine, native Kdenlive adapter, & `v-git` CLI
│   └── src/
│       ├── main.rs        # CLI & subcommands
│       ├── repo.rs        # Branching, commits, config, atomic refs, ancestor lookup
│       ├── kdenlive.rs    # Native MLT XML parser, UUID mapper, & sidecar restore
│       ├── server.rs      # Local HTTP API for `v-git serve`
│       ├── ui/index.html  # Embedded dark-mode Web UI
│       ├── vault.rs       # BLAKE3 media vault, caching, verify, relink
│       ├── diff.rs        # Neighbor-anchored snapshot differ
│       ├── merge.rs       # 3-way merge & conflict detection
│       └── model.rs       # Canonical data structures
├── schemas/               # JSON schemas (snapshot, operations, vault)
├── tests/                 # Rust unit tests & Python E2E integration tests
├── install.sh             # Build & install `v-git` binary locally
├── CONTRIBUTING.md
└── LICENSE                # MIT License
```

---

## Running Tests

```bash
# Rust unit tests & lints
cargo test
cargo clippy --all-targets -- -D warnings

# Python adapter & end-to-end tests
python3 -m unittest discover -s tests -p "test_*.py"
```

---

## License

MIT — see [LICENSE](LICENSE).
