use anyhow::{bail, Context, Result};
use chrono::Utc;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use uuid::Uuid;

use crate::diff::SnapshotDiffer;
use crate::model::{CommitMeta, RepoConfig, Snapshot};
use crate::vault::VaultManager;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadState {
    Branch(String),
    Detached(String),
}

pub struct RepoLock {
    lock_path: PathBuf,
}

impl Drop for RepoLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.lock_path);
    }
}

pub fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_name = format!(
        ".{}.tmp.{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("vit"),
        Uuid::new_v4().simple()
    );
    let tmp_path = path.with_file_name(tmp_name);
    let res = (|| -> Result<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        f.write_all(data)?;
        f.sync_all()?;
        fs::rename(&tmp_path, path)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    res
}

pub fn atomic_copy(src: &Path, dst: &Path) -> Result<()> {
    let data = fs::read(src)?;
    atomic_write(dst, &data)
}

pub fn validate_ref_name(name: &str) -> Result<()> {
    if name.is_empty() {
        bail!("Reference name cannot be empty");
    }
    if name.starts_with('-') {
        bail!("Reference name '{}' cannot start with '-'", name);
    }
    if name == "HEAD" || name.starts_with("ref:") || name.starts_with("detached:") {
        bail!("Reserved reference name '{}'", name);
    }
    if name.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!(
            "Invalid reference name '{}': cannot contain whitespace or control characters",
            name
        );
    }
    if name.contains("..") || name.contains('/') || name.contains('\\') || name.contains('\0') {
        bail!(
            "Invalid reference name '{}': cannot contain '..', '/', '\\', or null bytes",
            name
        );
    }
    Ok(())
}

pub struct Repository {
    pub root: PathBuf,
    pub vit_dir: PathBuf,
}

impl Repository {
    pub fn find(start_path: &Path) -> Result<Self> {
        let mut curr = start_path.canonicalize()?;
        loop {
            let candidate = curr.join(".v-git");
            if candidate.is_dir() {
                return Ok(Self {
                    root: curr,
                    vit_dir: candidate,
                });
            }
            if !curr.pop() {
                bail!(
                    "Not a v-git repository (or any of the parent directories). Run 'v-git init' first."
                );
            }
        }
    }

    pub fn acquire_lock(&self) -> Result<RepoLock> {
        let lock_path = self.vit_dir.join("LOCK");
        for attempt in 0..200 {
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(mut f) => {
                    let _ = writeln!(f, "{}", std::process::id());
                    return Ok(RepoLock { lock_path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    // Check for stale lock (>60s old) on first few checks
                    if attempt % 20 == 19 {
                        if let Ok(meta) = fs::metadata(&lock_path) {
                            if let Ok(age) = meta.modified().and_then(|m| {
                                std::time::SystemTime::now()
                                    .duration_since(m)
                                    .map_err(|_| std::io::Error::other("clock"))
                            }) {
                                if age.as_secs() > 60 {
                                    let _ = fs::remove_file(&lock_path);
                                    continue;
                                }
                            }
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                Err(e) => return Err(e.into()),
            }
        }
        bail!(
            "Repository is locked by another v-git process ({}). If no other process is running, remove it manually.",
            lock_path.display()
        );
    }

    pub fn init(
        path: &Path,
        adapter: Option<String>,
        project_file: Option<String>,
    ) -> Result<Self> {
        if let Some(ref adp) = adapter {
            if adp != "kdenlive" {
                bail!("Unsupported adapter '{}'. Supported: kdenlive", adp);
            }
        }

        let root = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let vit_dir = root.join(".v-git");

        if vit_dir.exists() {
            bail!("v-git repository already exists at {}", vit_dir.display());
        }

        let repo = Self {
            root: root.clone(),
            vit_dir: vit_dir.clone(),
        };

        if let Some(ref pf) = project_file {
            repo.resolve_project_path(pf)?;
        }

        fs::create_dir_all(vit_dir.join("versions"))?;
        fs::create_dir_all(vit_dir.join("adapter"))?;

        atomic_write(&vit_dir.join("HEAD"), b"ref: main")?;

        let branches: BTreeMap<String, String> = BTreeMap::new();
        atomic_write(
            &vit_dir.join("branches.json"),
            serde_json::to_string_pretty(&branches)?.as_bytes(),
        )?;

        let vault_index = crate::model::VaultIndex {
            version: 1,
            assets: BTreeMap::new(),
        };
        atomic_write(
            &vit_dir.join("vault.json"),
            serde_json::to_string_pretty(&vault_index)?.as_bytes(),
        )?;

        let detected_kdenlive = Self::detect_kdenlive_project(&root);
        let resolved_project = project_file.or_else(|| {
            if adapter.as_deref() == Some("kdenlive") || adapter.is_none() {
                detected_kdenlive
            } else {
                None
            }
        });
        let resolved_adapter = adapter.or_else(|| {
            resolved_project.as_ref().and_then(|p| {
                if p.ends_with(".kdenlive") {
                    Some("kdenlive".to_string())
                } else {
                    None
                }
            })
        });

        let config = RepoConfig {
            adapter: resolved_adapter,
            project_file: resolved_project,
            ..Default::default()
        };
        atomic_write(
            &vit_dir.join("config.json"),
            serde_json::to_string_pretty(&config)?.as_bytes(),
        )?;

        Ok(repo)
    }

    pub fn detect_kdenlive_project(root: &Path) -> Option<String> {
        let entries = fs::read_dir(root).ok()?;
        let mut matches = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                    if ext.eq_ignore_ascii_case("kdenlive") {
                        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                            matches.push(name.to_string());
                        }
                    }
                }
            }
        }
        if matches.len() == 1 {
            matches.into_iter().next()
        } else {
            None
        }
    }

    pub fn resolve_project_path(&self, project_file: &str) -> Result<PathBuf> {
        let rel = Path::new(project_file);
        if rel.is_absolute() {
            bail!(
                "project_file '{}' must be a relative path inside the repository",
                project_file
            );
        }
        for comp in rel.components() {
            if matches!(
                comp,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            ) {
                bail!(
                    "Invalid project_file '{}': path traversal is not allowed",
                    project_file
                );
            }
        }
        Ok(self.root.join(rel))
    }

    pub fn load_config(&self) -> Result<RepoConfig> {
        let p = self.vit_dir.join("config.json");
        if !p.exists() {
            return Ok(RepoConfig::default());
        }
        let content = fs::read_to_string(&p)?;
        let config: RepoConfig = serde_json::from_str(&content)?;
        Ok(config)
    }

    pub fn save_config(&self, config: &RepoConfig) -> Result<()> {
        let p = self.vit_dir.join("config.json");
        atomic_write(&p, serde_json::to_string_pretty(config)?.as_bytes())?;
        Ok(())
    }

    pub fn get_head_state(&self) -> Result<HeadState> {
        let head_path = self.vit_dir.join("HEAD");
        if !head_path.exists() {
            return Ok(HeadState::Branch("main".to_string()));
        }
        let raw = fs::read_to_string(head_path)?;
        let trimmed = raw.trim();
        if let Some(b) = trimmed.strip_prefix("ref: ") {
            return Ok(HeadState::Branch(b.trim().to_string()));
        }
        if let Some(cid) = trimmed.strip_prefix("detached: ") {
            return Ok(HeadState::Detached(cid.trim().to_string()));
        }
        if trimmed.starts_with("v-") && self.vit_dir.join("versions").join(trimmed).is_dir() {
            let branches = self.get_branches()?;
            if !branches.contains_key(trimmed) {
                return Ok(HeadState::Detached(trimmed.to_string()));
            }
        }
        Ok(HeadState::Branch(trimmed.to_string()))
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
        atomic_write(&p, serde_json::to_string_pretty(branches)?.as_bytes())?;
        Ok(())
    }

    pub fn get_latest_commit_id(&self, branch: &str) -> Result<Option<String>> {
        let branches = self.get_branches()?;
        Ok(branches.get(branch).filter(|s| !s.is_empty()).cloned())
    }

    pub fn resolve_head_commit(&self) -> Result<Option<String>> {
        match self.get_head_state()? {
            HeadState::Branch(b) => self.get_latest_commit_id(&b),
            HeadState::Detached(cid) => Ok(Some(cid)),
        }
    }

    pub fn load_meta(&self, commit_id: &str) -> Result<CommitMeta> {
        validate_ref_name(commit_id)?;
        let p = self
            .vit_dir
            .join("versions")
            .join(commit_id)
            .join("meta.json");
        let content = fs::read_to_string(&p)
            .with_context(|| format!("Cannot load metadata for commit: {}", commit_id))?;
        let meta: CommitMeta = serde_json::from_str(&content)?;
        Ok(meta)
    }

    pub fn load_snapshot(&self, commit_id: &str) -> Result<Snapshot> {
        validate_ref_name(commit_id)?;
        let p = self
            .vit_dir
            .join("versions")
            .join(commit_id)
            .join("snapshot.json");
        let content = fs::read_to_string(&p)
            .with_context(|| format!("Cannot load snapshot for commit: {}", commit_id))?;

        let meta = self.load_meta(commit_id)?;
        let actual_hash = format!("blake3:{}", blake3::hash(content.as_bytes()).to_hex());
        if meta.snapshot_hash != actual_hash {
            bail!(
                "Snapshot corruption detected for commit '{}': expected {}, got {}",
                commit_id,
                meta.snapshot_hash,
                actual_hash
            );
        }

        let snapshot: Snapshot = serde_json::from_str(&content)?;
        Ok(snapshot)
    }

    pub fn get_commit_sidecar_path(&self, commit_id: &str) -> Result<Option<PathBuf>> {
        let meta = self.load_meta(commit_id)?;
        let version_dir = self.vit_dir.join("versions").join(commit_id);
        if let Some(ref sf) = meta.sidecar_file {
            let p = version_dir.join(sf);
            if p.exists() {
                return Ok(Some(p));
            }
        }
        for fallback in ["sidecar.kdenlive", "sidecar.drt"] {
            let p = version_dir.join(fallback);
            if p.exists() {
                return Ok(Some(p));
            }
        }
        Ok(None)
    }

    pub fn is_working_tree_dirty(&self, project_path: &Path) -> Result<bool> {
        let Some(head_cid) = self.resolve_head_commit()? else {
            return Ok(project_path.exists());
        };
        let Some(sidecar_path) = self.get_commit_sidecar_path(&head_cid)? else {
            return Ok(project_path.exists());
        };
        if !project_path.exists() {
            return Ok(false);
        }
        let work_hash = VaultManager::hash_file(project_path)?;
        let head_hash = VaultManager::hash_file(&sidecar_path)?;
        Ok(work_hash != head_hash)
    }

    pub fn commit(
        &self,
        message: &str,
        snapshot: Snapshot,
        sidecar_path: Option<&Path>,
    ) -> Result<String> {
        let _lock = self.acquire_lock()?;
        let current_branch = match self.get_head_state()? {
            HeadState::Branch(b) => b,
            HeadState::Detached(cid) => {
                bail!(
                    "You are in detached HEAD state at '{}'. Run 'v-git branch <name>' and 'v-git checkout <name>' before committing.",
                    cid
                );
            }
        };
        let parent_ids: Vec<String> = self
            .get_latest_commit_id(&current_branch)?
            .into_iter()
            .collect();
        self.commit_with_parents_locked(message, snapshot, parent_ids, sidecar_path)
    }

    pub fn commit_with_parents_locked(
        &self,
        message: &str,
        snapshot: Snapshot,
        parent_ids: Vec<String>,
        sidecar_path: Option<&Path>,
    ) -> Result<String> {
        let current_branch = match self.get_head_state()? {
            HeadState::Branch(b) => b,
            HeadState::Detached(cid) => {
                bail!(
                    "You are in detached HEAD state at '{}'. Switch to a branch before committing.",
                    cid
                );
            }
        };

        let commit_id = format!("v-{}", Uuid::new_v4().simple());
        let parent_snapshot = match parent_ids.first() {
            Some(pid) => Some(self.load_snapshot(pid)?),
            None => None,
        };

        let ops = SnapshotDiffer::diff(parent_snapshot.as_ref(), &snapshot);

        let commit_dir = self.vit_dir.join("versions").join(&commit_id);
        fs::create_dir_all(&commit_dir)?;

        let snap_json = serde_json::to_string_pretty(&snapshot)?;
        atomic_write(&commit_dir.join("snapshot.json"), snap_json.as_bytes())?;

        let ops_json = serde_json::to_string_pretty(&ops)?;
        atomic_write(&commit_dir.join("ops.json"), ops_json.as_bytes())?;

        let mut saved_sidecar_name = None;
        if let Some(src_sidecar) = sidecar_path {
            if src_sidecar.exists() {
                let ext = src_sidecar
                    .extension()
                    .and_then(|e| e.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("bin");
                let sidecar_name = format!("sidecar.{}", ext);
                let target_sidecar = commit_dir.join(&sidecar_name);
                atomic_copy(src_sidecar, &target_sidecar)?;
                saved_sidecar_name = Some(sidecar_name);

                let _ = atomic_copy(src_sidecar, &self.vit_dir.join("current_sidecar"));
            }
        }

        let snap_hash = blake3::hash(snap_json.as_bytes()).to_hex().to_string();
        let author = self
            .load_config()
            .map(|c| c.user_name)
            .unwrap_or_else(|_| "Editor".to_string());

        let meta = CommitMeta {
            id: commit_id.clone(),
            parent_ids,
            author,
            message: message.to_string(),
            timestamp: Utc::now(),
            snapshot_hash: format!("blake3:{}", snap_hash),
            sidecar_file: saved_sidecar_name,
        };
        atomic_write(
            &commit_dir.join("meta.json"),
            serde_json::to_string_pretty(&meta)?.as_bytes(),
        )?;

        let mut branches = self.get_branches()?;
        branches.insert(current_branch, commit_id.clone());
        self.save_branches(&branches)?;

        Ok(commit_id)
    }

    pub fn create_branch(&self, branch_name: &str) -> Result<()> {
        validate_ref_name(branch_name)?;
        let _lock = self.acquire_lock()?;
        let mut branches = self.get_branches()?;
        if branches.contains_key(branch_name) {
            bail!("Branch '{}' already exists", branch_name);
        }

        let current_commit = self
            .resolve_head_commit()?
            .context("Cannot create branch before the initial commit.")?;

        branches.insert(branch_name.to_string(), current_commit);
        self.save_branches(&branches)?;
        Ok(())
    }

    pub fn resolve_checkout_target(&self, target: &str) -> Result<(HeadState, String)> {
        validate_ref_name(target)?;
        let branches = self.get_branches()?;
        if let Some(cid) = branches.get(target) {
            if cid.is_empty() {
                bail!("Branch '{}' has no commits yet", target);
            }
            return Ok((HeadState::Branch(target.to_string()), cid.clone()));
        }
        let version_dir = self.vit_dir.join("versions").join(target);
        if version_dir.join("meta.json").is_file() && version_dir.join("snapshot.json").is_file() {
            return Ok((HeadState::Detached(target.to_string()), target.to_string()));
        }
        bail!("Branch or commit '{}' not found", target);
    }

    pub fn apply_head_and_sidecar(&self, new_head: &HeadState, commit_id: &str) -> Result<()> {
        let head_str = match new_head {
            HeadState::Branch(b) => format!("ref: {}", b),
            HeadState::Detached(cid) => format!("detached: {}", cid),
        };
        atomic_write(&self.vit_dir.join("HEAD"), head_str.as_bytes())?;

        if let Some(sidecar) = self.get_commit_sidecar_path(commit_id)? {
            atomic_copy(&sidecar, &self.vit_dir.join("current_sidecar"))?;
        }
        Ok(())
    }

    pub fn find_common_ancestor(&self, commit_a: &str, commit_b: &str) -> Result<String> {
        let mut ancestors_a = BTreeSet::new();
        let mut queue_a = VecDeque::new();
        queue_a.push_back(commit_a.to_string());

        while let Some(cid) = queue_a.pop_front() {
            if !ancestors_a.insert(cid.clone()) {
                continue;
            }
            if let Ok(meta) = self.load_meta(&cid) {
                for pid in meta.parent_ids {
                    queue_a.push_back(pid);
                }
            }
        }

        let mut visited_b = BTreeSet::new();
        let mut queue_b = VecDeque::new();
        queue_b.push_back(commit_b.to_string());

        while let Some(cid) = queue_b.pop_front() {
            if !visited_b.insert(cid.clone()) {
                continue;
            }
            if ancestors_a.contains(&cid) {
                return Ok(cid);
            }
            if let Ok(meta) = self.load_meta(&cid) {
                for pid in meta.parent_ids {
                    queue_b.push_back(pid);
                }
            }
        }

        bail!(
            "No common ancestor found between commits {} and {}",
            commit_a,
            commit_b
        );
    }

    pub fn get_log(&self) -> Result<Vec<CommitMeta>> {
        let Some(start_cid) = self.resolve_head_commit()? else {
            return Ok(Vec::new());
        };

        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::new();
        let mut history = Vec::new();
        queue.push_back(start_cid);

        while let Some(cid) = queue.pop_front() {
            if !visited.insert(cid.clone()) {
                continue;
            }
            let Ok(meta) = self.load_meta(&cid) else {
                continue;
            };
            for pid in &meta.parent_ids {
                queue.push_back(pid.clone());
            }
            history.push(meta);
        }

        history.sort_by_key(|a| std::cmp::Reverse(a.timestamp));
        Ok(history)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_snap(name: &str) -> Snapshot {
        Snapshot {
            version: 1,
            timeline_name: name.to_string(),
            frame_rate: 24.0,
            start_timecode: "00:00:00:00".to_string(),
            tracks: BTreeMap::new(),
        }
    }

    #[test]
    fn test_validate_ref_name_rejects_unsafe_names() {
        assert!(validate_ref_name("main").is_ok());
        assert!(validate_ref_name("alt-cut_2").is_ok());
        assert!(validate_ref_name("").is_err());
        assert!(validate_ref_name("-bad").is_err());
        assert!(validate_ref_name("../etc").is_err());
        assert!(validate_ref_name("a/b").is_err());
        assert!(validate_ref_name("HEAD").is_err());
        assert!(validate_ref_name("ref: main").is_err());
        assert!(validate_ref_name("bad name").is_err());
        assert!(validate_ref_name("bad\nname").is_err());
    }

    #[test]
    fn test_detached_head_blocks_commit_and_empty_repo_blocks_branch() {
        let dir = std::env::temp_dir().join(format!("vit_repo_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let repo = Repository::init(
            &dir,
            Some("kdenlive".to_string()),
            Some("edit.kdenlive".to_string()),
        )
        .unwrap();

        assert!(repo.create_branch("alt").is_err());

        let c1 = repo.commit("c1", empty_snap("t1"), None).unwrap();
        let (head, cid) = repo.resolve_checkout_target(&c1).unwrap();
        assert_eq!(head, HeadState::Detached(c1.clone()));
        repo.apply_head_and_sidecar(&head, &cid).unwrap();

        assert!(repo.commit("should fail", empty_snap("t2"), None).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_multi_parent_common_ancestor() {
        let dir = std::env::temp_dir().join(format!("vit_ancestor_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let repo = Repository::init(&dir, None, None).unwrap();

        let c1 = repo.commit("c1", empty_snap("t1"), None).unwrap();
        repo.create_branch("b").unwrap();
        let c2 = repo.commit("c2", empty_snap("t2"), None).unwrap();

        let (hb, cid_b) = repo.resolve_checkout_target("b").unwrap();
        repo.apply_head_and_sidecar(&hb, &cid_b).unwrap();
        let c3 = repo.commit("c3", empty_snap("t3"), None).unwrap();

        let anc = repo.find_common_ancestor(&c2, &c3).unwrap();
        assert_eq!(anc, c1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_load_snapshot_detects_corruption() {
        let dir = std::env::temp_dir().join(format!("vit_corrupt_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let repo = Repository::init(&dir, None, None).unwrap();

        let cid = repo.commit("c1", empty_snap("t1"), None).unwrap();
        assert!(repo.load_snapshot(&cid).is_ok());

        // Tamper with snapshot.json on disk
        let snap_path = repo
            .vit_dir
            .join("versions")
            .join(&cid)
            .join("snapshot.json");
        let tampered = serde_json::to_string_pretty(&empty_snap("tampered")).unwrap();
        fs::write(&snap_path, tampered).unwrap();

        let err = repo.load_snapshot(&cid).unwrap_err();
        assert!(err.to_string().contains("Snapshot corruption detected"));

        let _ = fs::remove_dir_all(&dir);
    }
}
