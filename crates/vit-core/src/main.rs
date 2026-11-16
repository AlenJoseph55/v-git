use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};

mod diff;
mod merge;
mod model;
mod repo;
mod vault;

use diff::SnapshotDiffer;
use merge::ThreeWayMerger;
use model::Snapshot;
use repo::Repository;
use vault::VaultManager;

#[derive(Parser)]
#[command(name = "vit")]
#[command(about = "Git for video editors — version control with immutable media vault", long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize a new VIT repository in the current directory
    Init {
        #[arg(default_value = ".")]
        path: PathBuf,
    },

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
        snapshot: PathBuf,
        #[arg(long)]
        sidecar: Option<PathBuf>,
    },

    /// List, create, or switch branches
    Branch {
        name: Option<String>,
    },

    /// Switch to a branch or version
    Checkout {
        target: String,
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
    },
}

#[derive(Subcommand)]
enum VaultCommands {
    /// Add/register footage into the immutable media vault
    Add {
        file_path: PathBuf,
    },
    /// Fast BLAKE3 hash computation for a media file
    Hash {
        file_path: PathBuf,
    },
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
        Commands::Init { path } => {
            let r = Repository::init(&path)?;
            println!("Initialized empty VIT repository in {}", r.vit_dir.display());
        }

        Commands::Vault { sub } => {
            let r = Repository::find(Path::new("."))?;
            let vault = VaultManager::new(&r.root);

            match sub {
                VaultCommands::Add { file_path } => {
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
                        for (h, err) in broken {
                            println!("  [!] {} -> {}", h, err);
                        }
                    }
                }
                VaultCommands::Relink { old_prefix, new_prefix } => {
                    let count = vault.relink_paths(&old_prefix, &new_prefix)?;
                    println!("Successfully relinked {} media asset path(s).", count);
                }
            }
        }

        Commands::Commit { message, snapshot, sidecar } => {
            let r = Repository::find(Path::new("."))?;
            let snap_str = std::fs::read_to_string(&snapshot)
                .with_context(|| format!("Failed to read snapshot file: {}", snapshot.display()))?;
            let snap: Snapshot = serde_json::from_str(&snap_str)
                .context("Snapshot JSON does not match canonical VIT snapshot format")?;

            let commit_id = r.commit(&message, snap, sidecar.as_deref())?;
            println!("[{}] {}", commit_id, message);
        }

        Commands::Branch { name } => {
            let r = Repository::find(Path::new("."))?;
            if let Some(branch_name) = name {
                r.create_branch(&branch_name)?;
                println!("Created branch '{}'", branch_name);
            } else {
                let current = r.get_head_branch()?;
                let branches = r.get_branches()?;
                for b in branches.keys() {
                    if b == &current {
                        println!("* {} (current)", b);
                    } else {
                        println!("  {}", b);
                    }
                }
            }
        }

        Commands::Checkout { target } => {
            let r = Repository::find(Path::new("."))?;
            r.checkout(&target)?;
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
            let head = r.get_head_branch()?;
            let latest = r.get_latest_commit_id(&head)?;
            println!("On branch {}", head);
            match latest {
                Some(cid) => println!("Latest commit: {}", cid),
                None => println!("No commits yet."),
            }
        }

        Commands::Diff { commit_a, commit_b } => {
            let r = Repository::find(Path::new("."))?;
            let (snap_a, snap_b) = match (commit_a, commit_b) {
                (Some(a), Some(b)) => (Some(r.load_snapshot(&a)?), r.load_snapshot(&b)?),
                (Some(a), None) => {
                    let head = r.get_head_branch()?;
                    let latest = r.get_latest_commit_id(&head)?
                        .context("No commit to compare with")?;
                    (Some(r.load_snapshot(&a)?), r.load_snapshot(&latest)?)
                }
                (None, Some(b)) => {
                    (None, r.load_snapshot(&b)?)
                }
                (None, None) => {
                    let head = r.get_head_branch()?;
                    let latest = r.get_latest_commit_id(&head)?
                        .context("No commits in current branch to diff")?;
                    let snap = r.load_snapshot(&latest)?;
                    (None, snap)
                }
            };

            let ops = SnapshotDiffer::diff(snap_a.as_ref(), &snap_b);
            println!("Timeline changes ({} operations):", ops.len());
            for op in ops {
                println!("  [{}] {} on track {} (after: {:?})", op.op, op.clip_id, op.track, op.after);
            }
        }

        Commands::Merge { branch } => {
            let r = Repository::find(Path::new("."))?;
            let head_branch = r.get_head_branch()?;
            let head_cid = r.get_latest_commit_id(&head_branch)?
                .context("Current branch has no commits to merge into")?;
            let target_cid = r.get_latest_commit_id(&branch)?
                .context(format!("Branch '{}' has no commits", branch))?;

            let snap_a = r.load_snapshot(&head_cid)?;
            let snap_b = r.load_snapshot(&target_cid)?;

            // True three-way merge: find common ancestor commit
            let ancestor_cid = r.find_common_ancestor(&head_cid, &target_cid)?;
            let base = r.load_snapshot(&ancestor_cid)?;

            match ThreeWayMerger::merge(&base, &snap_a, &snap_b) {
                Ok(merged_snapshot) => {
                    let msg = format!("Merge branch '{}' into {}", branch, head_branch);
                    let commit_id = r.commit(&msg, merged_snapshot, None)?;
                    println!("Merged branch '{}' into {} (Commit: {})", branch, head_branch, commit_id);
                }
                Err(conflicts) => {
                    println!("\x1b[31mAutomatic merge failed with {} conflict(s):\x1b[0m", conflicts.len());
                    for c in conflicts {
                        println!("  [Conflict on clip {}]: {}", c.clip_id, c.description);
                    }
                    bail!("Merge halted. Resolve conflicts before proceeding.");
                }
            }
        }
    }

    Ok(())
}
