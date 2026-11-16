use anyhow::{bail, Context, Result};
use chrono::Utc;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

use crate::diff::SnapshotDiffer;
use crate::model::{CommitMeta, Snapshot};

pub struct Repository {
    pub root: PathBuf,
    pub vit_dir: PathBuf,
}

impl Repository {
    pub fn find(start_path: &Path) -> Result<Self> {
        let mut curr = start_path.canonicalize()?;
        loop {
            let candidate = curr.join(".vit");
            if candidate.is_dir() {
                return Ok(Self {
                    root: curr,
                    vit_dir: candidate,
                });
            }
            if !curr.pop() {
                bail!("Not a VIT repository (or any of the parent directories). Run 'vit init' first.");
            }
        }
    }

    pub fn init(path: &Path) -> Result<Self> {
        let root = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let vit_dir = root.join(".vit");

        if vit_dir.exists() {
            bail!("VIT repository already exists at {}", vit_dir.display());
        }

        fs::create_dir_all(vit_dir.join("versions"))?;
        fs::create_dir_all(vit_dir.join("adapter"))?;

        // Initialize HEAD to main
        fs::write(vit_dir.join("HEAD"), "main")?;

        // Initialize branches.json
        let branches: BTreeMap<String, String> = BTreeMap::new();
        fs::write(
            vit_dir.join("branches.json"),
            serde_json::to_string_pretty(&branches)?,
        )?;

        // Initialize empty vault.json
        let vault_index = crate::model::VaultIndex {
            version: 1,
            assets: BTreeMap::new(),
        };
        fs::write(
            vit_dir.join("vault.json"),
            serde_json::to_string_pretty(&vault_index)?,
        )?;

        // Initialize config.json
        let config = serde_json::json!({
            "version": 1,
            "user_name": "Editor",
            "default_branch": "main"
        });
        fs::write(
            vit_dir.join("config.json"),
            serde_json::to_string_pretty(&config)?,
        )?;

        Ok(Self { root, vit_dir })
    }

    pub fn get_head_branch(&self) -> Result<String> {
        let head_path = self.vit_dir.join("HEAD");
        if !head_path.exists() {
            return Ok("main".to_string());
        }
        let branch = fs::read_to_string(head_path)?;
        Ok(branch.trim().to_string())
    }

    pub fn get_branches(&self) -> Result<BTreeMap<String, String>> {
        let p = self.vit_dir.join("branches.json");
        if !p.exists() {
            return Ok(BTreeMap::new());
        }
        let content = fs::read_to_string(p)?;
        let map: BTreeMap<String, String> = serde_json::from_str(&content)?;
        Ok(map)
    }

    pub fn save_branches(&self, branches: &BTreeMap<String, String>) -> Result<()> {
        let p = self.vit_dir.join("branches.json");
        let content = serde_json::to_string_pretty(branches)?;
        fs::write(p, content)?;
        Ok(())
    }

    pub fn get_latest_commit_id(&self, branch: &str) -> Result<Option<String>> {
        let branches = self.get_branches()?;
        Ok(branches.get(branch).cloned())
    }

    pub fn load_snapshot(&self, commit_id: &str) -> Result<Snapshot> {
        let p = self.vit_dir.join("versions").join(commit_id).join("snapshot.json");
        let content = fs::read_to_string(&p)
            .with_context(|| format!("Cannot load snapshot for commit: {}", commit_id))?;
        let snapshot: Snapshot = serde_json::from_str(&content)?;
        Ok(snapshot)
    }

    pub fn commit(
        &self,
        message: &str,
        snapshot: Snapshot,
        sidecar_path: Option<&Path>,
    ) -> Result<String> {
        let commit_id = format!("v-{}", Uuid::new_v4().simple());
        let current_branch = self.get_head_branch()?;
        let parent_id = self.get_latest_commit_id(&current_branch)?;

        let parent_snapshot = match &parent_id {
            Some(pid) => Some(self.load_snapshot(pid)?),
            None => None,
        };

        // Derive neighbor-anchored operations by diffing parent snapshot vs current
        let ops = SnapshotDiffer::diff(parent_snapshot.as_ref(), &snapshot);

        let commit_dir = self.vit_dir.join("versions").join(&commit_id);
        fs::create_dir_all(&commit_dir)?;

        // 1. Save snapshot (SOURCE OF TRUTH)
        let snap_json = serde_json::to_string_pretty(&snapshot)?;
        fs::write(commit_dir.join("snapshot.json"), &snap_json)?;

        // 2. Save derived ops
        let ops_json = serde_json::to_string_pretty(&ops)?;
        fs::write(commit_dir.join("ops.json"), ops_json)?;

        // 3. Save sidecar .drt if supplied
        let mut saved_sidecar_name = None;
        if let Some(src_sidecar) = sidecar_path {
            if src_sidecar.exists() {
                let target_sidecar = commit_dir.join("sidecar.drt");
                fs::copy(src_sidecar, &target_sidecar)?;
                saved_sidecar_name = Some("sidecar.drt".to_string());

                // Also copy to current_sidecar.drt for quick access
                let _ = fs::copy(src_sidecar, self.vit_dir.join("current_sidecar.drt"));
            }
        }

        let snap_hash = blake3::hash(snap_json.as_bytes()).to_hex().to_string();

        // 4. Save commit metadata
        let meta = CommitMeta {
            id: commit_id.clone(),
            parent_ids: parent_id.into_iter().collect(),
            author: "Editor".to_string(),
            message: message.to_string(),
            timestamp: Utc::now(),
            snapshot_hash: format!("blake3:{}", snap_hash),
            sidecar_file: saved_sidecar_name,
        };
        fs::write(
            commit_dir.join("meta.json"),
            serde_json::to_string_pretty(&meta)?,
        )?;

        // Update branch pointer
        let mut branches = self.get_branches()?;
        branches.insert(current_branch, commit_id.clone());
        self.save_branches(&branches)?;

        Ok(commit_id)
    }

    pub fn create_branch(&self, branch_name: &str) -> Result<()> {
        let mut branches = self.get_branches()?;
        if branches.contains_key(branch_name) {
            bail!("Branch '{}' already exists", branch_name);
        }
        let current_branch = self.get_head_branch()?;
        let current_commit = branches.get(&current_branch).cloned();

        if let Some(commit_id) = current_commit {
            branches.insert(branch_name.to_string(), commit_id);
            self.save_branches(&branches)?;
        } else {
            // New empty branch
            branches.insert(branch_name.to_string(), "".to_string());
            self.save_branches(&branches)?;
        }
        Ok(())
    }

    pub fn checkout(&self, target: &str) -> Result<()> {
        let branches = self.get_branches()?;
        let commit_id = if let Some(cid) = branches.get(target) {
            fs::write(self.vit_dir.join("HEAD"), target)?;
            cid.clone()
        } else {
            // Check if target is a direct commit ID
            let version_dir = self.vit_dir.join("versions").join(target);
            if version_dir.exists() {
                fs::write(self.vit_dir.join("HEAD"), target)?;
                target.to_string()
            } else {
                bail!("Branch or commit '{}' not found", target);
            }
        };

        // If target commit has sidecar.drt, update current_sidecar.drt
        let sidecar = self.vit_dir.join("versions").join(&commit_id).join("sidecar.drt");
        if sidecar.exists() {
            fs::copy(sidecar, self.vit_dir.join("current_sidecar.drt"))?;
        }

        Ok(())
    }

    pub fn find_common_ancestor(&self, commit_a: &str, commit_b: &str) -> Result<String> {
        let mut ancestors_a = std::collections::BTreeSet::new();
        let mut curr = Some(commit_a.to_string());

        while let Some(cid) = curr {
            ancestors_a.insert(cid.clone());
            let meta_path = self.vit_dir.join("versions").join(&cid).join("meta.json");
            if !meta_path.exists() {
                break;
            }
            let content = fs::read_to_string(meta_path)?;
            let meta: CommitMeta = serde_json::from_str(&content)?;
            curr = meta.parent_ids.first().cloned();
        }

        let mut curr_b = Some(commit_b.to_string());
        while let Some(cid) = curr_b {
            if ancestors_a.contains(&cid) {
                return Ok(cid);
            }
            let meta_path = self.vit_dir.join("versions").join(&cid).join("meta.json");
            if !meta_path.exists() {
                break;
            }
            let content = fs::read_to_string(meta_path)?;
            let meta: CommitMeta = serde_json::from_str(&content)?;
            curr_b = meta.parent_ids.first().cloned();
        }

        bail!("No common ancestor found between commits {} and {}", commit_a, commit_b);
    }

    pub fn get_log(&self) -> Result<Vec<CommitMeta>> {
        let current_branch = self.get_head_branch()?;
        let mut curr_commit = self.get_latest_commit_id(&current_branch)?;
        let mut history = Vec::new();

        while let Some(cid) = curr_commit {
            let meta_path = self.vit_dir.join("versions").join(&cid).join("meta.json");
            if !meta_path.exists() {
                break;
            }
            let content = fs::read_to_string(meta_path)?;
            let meta: CommitMeta = serde_json::from_str(&content)?;
            curr_commit = meta.parent_ids.first().cloned();
            history.push(meta);
        }

        Ok(history)
    }
}
