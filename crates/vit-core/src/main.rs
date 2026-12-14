use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};

mod diff;
mod kdenlive;
mod merge;
mod model;
mod repo;
mod server;
mod vault;

use diff::SnapshotDiffer;
use kdenlive::KdenliveAdapter;
use merge::ThreeWayMerger;
use model::Snapshot;
use repo::{HeadState, Repository};
use vault::VaultManager;

#[derive(Parser)]
#[command(name = "v-git")]
#[command(about = "Git for video editors — version control with immutable media vault", long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize a new v-git repository in the current directory
    Init {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        adapter: Option<String>,
        #[arg(long)]
        project: Option<String>,
    },

    /// Get or set repository configuration (adapter, project_file, user_name)
    Config { key: String, value: Option<String> },

    /// Vault operations for immutable media management
    Vault {
        #[command(subcommand)]
        sub: VaultCommands,
    },

    /// Commit the current timeline state into version history
    Commit {
        #[arg(short, long)]
        message: String,
        #[arg(long)]
        snapshot: Option<PathBuf>,
        #[arg(long)]
        sidecar: Option<PathBuf>,
    },

    /// List, create, or switch branches
    Branch { name: Option<String> },

    /// Switch to a branch or version
    Checkout {
        target: String,
        #[arg(long)]
        no_reload: bool,
        #[arg(long)]
        no_adapter: bool,
        #[arg(short, long)]
        force: bool,
    },

    /// Show version history log
    Log,

    /// Show working state and current branch status
    Status,

    /// Show differences between versions or commits
    Diff {
        commit_a: Option<String>,
        commit_b: Option<String>,
    },

    /// Three-way merge a branch into the current branch
    Merge {
        branch: String,
        #[arg(long, default_value = "ours")]
        strategy_sidecar: String,
    },

    /// Launch the local v-git Web UI for visual timeline & branch exploration
    Serve {
        #[arg(long, default_value_t = 7474)]
        port: u16,
        #[arg(long)]
        no_open: bool,
    },
}

#[derive(Subcommand)]
enum VaultCommands {
    /// Add/register footage into the immutable media vault
    Add { file_path: PathBuf },
    /// Fast BLAKE3 hash computation for a media file
    Hash { file_path: PathBuf },
    /// Verify integrity of all vault references
    Verify {
        #[arg(long)]
        full: bool,
    },
    /// Relink media paths when footage moved to a new drive/path
    Relink {
        old_prefix: String,
        new_prefix: String,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Init {
            path,
            adapter,
            project,
        } => {
            let r = Repository::init(&path, adapter, project)?;
            println!(
                "Initialized empty v-git repository in {}",
                r.vit_dir.display()
            );
            if let Ok(cfg) = r.load_config() {
                if let Some(adp) = cfg.adapter {
                    match cfg.project_file {
                        Some(pf) => println!("Configured adapter: {} (project: {})", adp, pf),
                        None => println!("Configured adapter: {}", adp),
                    }
                }
            }
        }

        Commands::Config { key, value } => {
            let r = Repository::find(Path::new("."))?;
            let mut cfg = r.load_config()?;
            match value {
                Some(val) => {
                    let _lock = r.acquire_lock()?;
                    match key.as_str() {
                        "adapter" => cfg.adapter = Some(val.clone()),
                        "project" | "project_file" => {
                            r.resolve_project_path(&val)?;
                            cfg.project_file = Some(val.clone());
                        }
                        "user_name" => cfg.user_name = val.clone(),
                        _ => bail!(
                            "Unknown config key '{}'. Valid keys: adapter, project_file, user_name",
                            key
                        ),
                    }
                    r.save_config(&cfg)?;
                    println!("Set {} = {}", key, val);
                }
                None => {
                    let current = match key.as_str() {
                        "adapter" => cfg.adapter,
                        "project" | "project_file" => cfg.project_file,
                        "user_name" => Some(cfg.user_name),
                        _ => bail!("Unknown config key '{}'", key),
                    };
                    println!("{}", current.unwrap_or_else(|| "(unset)".to_string()));
                }
            }
        }

        Commands::Vault { sub } => {
            let r = Repository::find(Path::new("."))?;
            let vault = VaultManager::new(&r.root);

            match sub {
                VaultCommands::Add { file_path } => {
                    let _lock = r.acquire_lock()?;
                    let asset = vault.ingest_file(&file_path)?;
                    println!("Vault registered: {} ({})", asset.file_path, asset.hash);
                }
                VaultCommands::Hash { file_path } => {
                    let hash = VaultManager::hash_file(&file_path)?;
                    println!("{}", hash);
                }
                VaultCommands::Verify { full } => {
                    let broken = vault.verify_integrity(full)?;
                    if broken.is_empty() {
                        println!("All vault media references are verified intact.");
                    } else {
                        println!("Found {} issues in vault:", broken.len());
                        for (h, err) in &broken {
                            println!("  [!] {} -> {}", h, err);
                        }
                        bail!(
                            "Vault integrity verification failed with {} issue(s).",
                            broken.len()
                        );
                    }
                }
                VaultCommands::Relink {
                    old_prefix,
                    new_prefix,
                } => {
                    let _lock = r.acquire_lock()?;
                    let count = vault.relink_paths(&old_prefix, &new_prefix)?;
                    println!("Successfully relinked {} media asset path(s).", count);
                }
            }
        }

        Commands::Commit {
            message,
            snapshot,
            sidecar,
        } => {
            let r = Repository::find(Path::new("."))?;
            if let Some(snap_path) = snapshot {
                let snap_str = std::fs::read_to_string(&snap_path).with_context(|| {
                    format!("Failed to read snapshot file: {}", snap_path.display())
                })?;
                let snap: Snapshot = serde_json::from_str(&snap_str)
                    .context("Snapshot JSON does not match canonical v-git snapshot format")?;

                let commit_id = r.commit(&message, snap, sidecar.as_deref())?;
                println!("[{}] {}", commit_id, message);
            } else {
                let (adapter, project_file) = resolve_adapter_context(&r)?;
                run_adapter_commit(&r, &adapter, project_file.as_deref(), &message)?;
            }
        }

        Commands::Branch { name } => {
            let r = Repository::find(Path::new("."))?;
            if let Some(branch_name) = name {
                r.create_branch(&branch_name)?;
                println!("Created branch '{}'", branch_name);
            } else {
                let current = match r.get_head_state()? {
                    HeadState::Branch(b) => Some(b),
                    HeadState::Detached(cid) => {
                        println!("* (HEAD detached at {})", cid);
                        None
                    }
                };
                let branches = r.get_branches()?;
                for b in branches.keys() {
                    if current.as_deref() == Some(b.as_str()) {
                        println!("* {} (current)", b);
                    } else {
                        println!("  {}", b);
                    }
                }
            }
        }

        Commands::Checkout {
            target,
            no_reload,
            no_adapter,
            force,
        } => {
            let r = Repository::find(Path::new("."))?;
            let _lock = r.acquire_lock()?;
            let (new_head, target_cid) = r.resolve_checkout_target(&target)?;

            if !no_adapter {
                if let Ok((adapter, project_file)) = resolve_adapter_context(&r) {
                    if adapter == "kdenlive" {
                        let pf = project_file.as_deref().context(
                            "No Kdenlive project file configured. Run 'v-git config project_file <file.kdenlive>'.",
                        )?;
                        let project_path = r.resolve_project_path(pf)?;
                        if !force && r.is_working_tree_dirty(&project_path)? {
                            bail!(
                                "Uncommitted changes in '{}'. Commit your edits first or pass '--force' to discard them.",
                                project_path.display()
                            );
                        }
                        if let Some(target_sidecar) = r.get_commit_sidecar_path(&target_cid)? {
                            KdenliveAdapter::restore_sidecar(
                                &target_sidecar,
                                &project_path,
                                no_reload,
                            )?;
                        }
                    } else {
                        bail!("Unsupported adapter '{}'. Supported: kdenlive", adapter);
                    }
                }
            }

            r.apply_head_and_sidecar(&new_head, &target_cid)?;
            println!("Switched to '{}'", target);
        }

        Commands::Log => {
            let r = Repository::find(Path::new("."))?;
            let history = r.get_log()?;
            if history.is_empty() {
                println!("No commits yet on this branch.");
                return Ok(());
            }

            for meta in history {
                println!("\x1b[33mcommit {}\x1b[0m", meta.id);
                println!("Author: {}", meta.author);
                println!("Date:   {}", meta.timestamp);
                if let Some(sidecar) = meta.sidecar_file {
                    println!("Sidecar: {}", sidecar);
                }
                println!("\n    {}\n", meta.message);
            }
        }

        Commands::Status => {
            let r = Repository::find(Path::new("."))?;
            match r.get_head_state()? {
                HeadState::Branch(b) => println!("On branch {}", b),
                HeadState::Detached(cid) => println!("HEAD detached at {}", cid),
            }
            match r.resolve_head_commit()? {
                Some(cid) => println!("Latest commit: {}", cid),
                None => println!("No commits yet."),
            }
            if let Ok(cfg) = r.load_config() {
                if let Some(pf) = cfg.project_file {
                    if let Ok(pp) = r.resolve_project_path(&pf) {
                        if r.is_working_tree_dirty(&pp).unwrap_or(false) {
                            println!("Modified: {} (uncommitted changes)", pf);
                        } else {
                            println!("Working tree clean ({})", pf);
                        }
                    }
                }
            }
        }

        Commands::Diff { commit_a, commit_b } => {
            let r = Repository::find(Path::new("."))?;
            let (snap_a, snap_b) = match (commit_a, commit_b) {
                (Some(a), Some(b)) => {
                    let cid_a = resolve_ref_to_commit_id(&r, &a)?;
                    let cid_b = resolve_ref_to_commit_id(&r, &b)?;
                    (Some(r.load_snapshot(&cid_a)?), r.load_snapshot(&cid_b)?)
                }
                (Some(a), None) => {
                    let cid_a = resolve_ref_to_commit_id(&r, &a)?;
                    let latest = r
                        .resolve_head_commit()?
                        .context("No commit to compare with")?;
                    (Some(r.load_snapshot(&cid_a)?), r.load_snapshot(&latest)?)
                }
                (None, Some(b)) => {
                    let cid_b = resolve_ref_to_commit_id(&r, &b)?;
                    (None, r.load_snapshot(&cid_b)?)
                }
                (None, None) => {
                    let latest = r
                        .resolve_head_commit()?
                        .context("No commits in current branch to diff")?;
                    let head_snap = r.load_snapshot(&latest)?;

                    // If working .kdenlive file is dirty, diff HEAD vs working tree; else diff parent vs HEAD
                    let working_snap = r
                        .load_config()
                        .ok()
                        .and_then(|c| c.project_file)
                        .and_then(|pf| r.resolve_project_path(&pf).ok())
                        .filter(|pp| pp.exists() && r.is_working_tree_dirty(pp).unwrap_or(false))
                        .and_then(|pp| {
                            KdenliveAdapter::parse_to_snapshot(&r.vit_dir, &pp, Some(&head_snap))
                                .ok()
                        });

                    if let Some(ws) = working_snap {
                        (Some(head_snap), ws)
                    } else {
                        let meta = r.load_meta(&latest)?;
                        let parent_snap = match meta.parent_ids.first() {
                            Some(pid) => Some(r.load_snapshot(pid)?),
                            None => None,
                        };
                        (parent_snap, head_snap)
                    }
                }
            };

            let ops = SnapshotDiffer::diff(snap_a.as_ref(), &snap_b);
            println!("Timeline changes ({} operations):", ops.len());
            for op in ops {
                println!(
                    "  [{}] {} on track {} (after: {:?})",
                    op.op, op.clip_id, op.track, op.after
                );
            }
        }

        Commands::Merge {
            branch,
            strategy_sidecar,
        } => {
            repo::validate_ref_name(&branch)?;
            let r = Repository::find(Path::new("."))?;
            let _lock = r.acquire_lock()?;
            let head_branch = match r.get_head_state()? {
                HeadState::Branch(b) => b,
                HeadState::Detached(_) => {
                    bail!("Cannot merge into a detached HEAD. Checkout a branch first.")
                }
            };
            if branch == head_branch {
                bail!("Cannot merge branch '{}' into itself.", branch);
            }

            if let Ok(cfg) = r.load_config() {
                if let Some(ref pf) = cfg.project_file {
                    let pp = r.resolve_project_path(pf)?;
                    if r.is_working_tree_dirty(&pp)? {
                        bail!(
                            "Uncommitted changes in '{}'. Commit or discard them before merging.",
                            pp.display()
                        );
                    }
                }
            }

            let head_cid = r
                .get_latest_commit_id(&head_branch)?
                .context("Current branch has no commits to merge into")?;
            let target_cid = r
                .get_latest_commit_id(&branch)?
                .context(format!("Branch '{}' has no commits", branch))?;

            let snap_a = r.load_snapshot(&head_cid)?;
            let snap_b = r.load_snapshot(&target_cid)?;

            let ancestor_cid = r.find_common_ancestor(&head_cid, &target_cid)?;
            let base = r.load_snapshot(&ancestor_cid)?;

            let sidecar_choice = match strategy_sidecar.as_str() {
                "ours" => r.get_commit_sidecar_path(&head_cid)?,
                "theirs" => r.get_commit_sidecar_path(&target_cid)?,
                other => bail!(
                    "Invalid --strategy-sidecar '{}'. Use 'ours' or 'theirs'.",
                    other
                ),
            };

            match ThreeWayMerger::merge(&base, &snap_a, &snap_b) {
                Ok(merged_snapshot) => {
                    let msg = format!("Merge branch '{}' into {}", branch, head_branch);
                    let commit_id = r.commit_with_parents_locked(
                        &msg,
                        merged_snapshot,
                        vec![head_cid, target_cid],
                        sidecar_choice.as_deref(),
                    )?;

                    // Restore chosen sidecar to working project file so working tree stays in sync
                    if let (Some(sc), Ok(cfg)) = (sidecar_choice, r.load_config()) {
                        if let Some(pf) = cfg.project_file {
                            let pp = r.resolve_project_path(&pf)?;
                            KdenliveAdapter::restore_sidecar(&sc, &pp, true)?;
                        }
                    }

                    println!(
                        "Merged branch '{}' into {} (Commit: {})",
                        branch, head_branch, commit_id
                    );
                    println!(
                        "Note: NLE sidecar was carried from '{}' (--strategy-sidecar {}). Review cuts/effects from the other branch in your NLE.",
                        strategy_sidecar, strategy_sidecar
                    );
                }
                Err(conflicts) => {
                    println!(
                        "\x1b[31mAutomatic merge failed with {} conflict(s):\x1b[0m",
                        conflicts.len()
                    );
                    for c in conflicts {
                        println!("  [Conflict on clip {}]: {}", c.clip_id, c.description);
                    }
                    bail!("Merge halted. Resolve conflicts before proceeding.");
                }
            }
        }

        Commands::Serve { port, no_open } => {
            let r = Repository::find(Path::new("."))?;
            server::run_server(&r.root, port, !no_open)?;
        }
    }

    Ok(())
}

fn resolve_adapter_context(r: &Repository) -> Result<(String, Option<String>)> {
    let mut cfg = r.load_config()?;
    let mut dirty = false;

    if cfg.adapter.is_none() {
        if let Some(detected) = Repository::detect_kdenlive_project(&r.root) {
            cfg.adapter = Some("kdenlive".to_string());
            cfg.project_file = Some(detected);
            dirty = true;
        }
    }

    if dirty {
        let _ = r.save_config(&cfg);
    }

    let adapter = cfg.adapter.context(
        "No NLE adapter configured. Run 'v-git config adapter kdenlive' (with 'v-git config project_file <file.kdenlive>') or pass '--snapshot'.",
    )?;

    Ok((adapter, cfg.project_file))
}

fn resolve_ref_to_commit_id(r: &Repository, ref_or_cid: &str) -> Result<String> {
    if let Some(cid) = r.get_latest_commit_id(ref_or_cid)? {
        return Ok(cid);
    }
    Ok(ref_or_cid.to_string())
}

fn run_adapter_commit(
    r: &Repository,
    adapter: &str,
    project_file: Option<&str>,
    message: &str,
) -> Result<()> {
    match adapter {
        "kdenlive" => {
            let _lock = r.acquire_lock()?;
            let pf = project_file.context(
                "No Kdenlive project file configured. Run 'v-git config project_file <file.kdenlive>'.",
            )?;
            let project_path = r.resolve_project_path(pf)?;
            let parent_snapshot = r
                .resolve_head_commit()?
                .and_then(|cid| r.load_snapshot(&cid).ok());
            let parent_ids: Vec<String> = r.resolve_head_commit()?.into_iter().collect();
            let snapshot = KdenliveAdapter::parse_to_snapshot(
                &r.vit_dir,
                &project_path,
                parent_snapshot.as_ref(),
            )?;
            let commit_id =
                r.commit_with_parents_locked(message, snapshot, parent_ids, Some(&project_path))?;
            println!("[{}] {}", commit_id, message);
            Ok(())
        }
        other => bail!("Unsupported adapter '{}'. Supported: kdenlive", other),
    }
}
