use anyhow::{Context, Result};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::model::{VaultAsset, VaultIndex};
use crate::repo::atomic_write;

pub struct VaultManager {
    vault_file: PathBuf,
}

impl VaultManager {
    pub fn new(repo_root: &Path) -> Self {
        Self {
            vault_file: repo_root.join(".v-git").join("vault.json"),
        }
    }

    /// Computes BLAKE3 hash of a file using fast streaming.
    pub fn hash_file(path: &Path) -> Result<String> {
        let mut file = File::open(path)
            .with_context(|| format!("Failed to open file for hashing: {}", path.display()))?;
        let mut hasher = blake3::Hasher::new();
        let mut buffer = vec![0u8; 1024 * 1024]; // 1MB heap buffer

        loop {
            let bytes_read = file.read(&mut buffer)?;
            if bytes_read == 0 {
                break;
            }
            hasher.update(&buffer[..bytes_read]);
        }

        let hash_hex = hasher.finalize().to_hex().to_string();
        Ok(format!("blake3:{}", hash_hex))
    }

    pub fn load_index(&self) -> Result<VaultIndex> {
        if !self.vault_file.exists() {
            return Ok(VaultIndex {
                version: 1,
                assets: Default::default(),
            });
        }
        let content = std::fs::read_to_string(&self.vault_file)?;
        let index: VaultIndex = serde_json::from_str(&content)?;
        Ok(index)
    }

    pub fn save_index(&self, index: &VaultIndex) -> Result<()> {
        let content = serde_json::to_string_pretty(index)?;
        atomic_write(&self.vault_file, content.as_bytes())?;
        Ok(())
    }

    /// Resolves a media file using an in-memory VaultIndex cache, hashing only if new or changed.
    pub fn get_or_ingest_cached(index: &mut VaultIndex, path: &Path) -> Result<(VaultAsset, bool)> {
        let canonical_path = path
            .canonicalize()
            .with_context(|| format!("Cannot resolve canonical path for: {}", path.display()))?;
        let metadata = std::fs::metadata(&canonical_path)?;
        let size = metadata.len();
        let mtime = metadata
            .modified()
            .unwrap_or(SystemTime::UNIX_EPOCH)
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64();
        let canonical_str = canonical_path.to_string_lossy().to_string();

        if let Some(existing) = index.assets.values().find(|a| {
            a.file_path == canonical_str
                && a.file_size_bytes == size
                && (a.last_modified_timestamp - mtime).abs() < 1e-6
        }) {
            return Ok((existing.clone(), false));
        }

        let hash = Self::hash_file(&canonical_path)?;
        let asset = VaultAsset {
            hash: hash.clone(),
            file_path: canonical_str,
            file_size_bytes: size,
            last_modified_timestamp: mtime,
        };
        index.assets.insert(hash, asset.clone());
        Ok((asset, true))
    }

    /// Ingests a media file into the vault by reference without copying.
    pub fn ingest_file(&self, path: &Path) -> Result<VaultAsset> {
        let mut index = self.load_index()?;
        let (asset, changed) = Self::get_or_ingest_cached(&mut index, path)?;
        if changed {
            self.save_index(&index)?;
        }
        Ok(asset)
    }

    /// Verifies all vault media references exist and match recorded file sizes.
    pub fn verify_integrity(&self, full_rehash: bool) -> Result<Vec<(String, String)>> {
        let index = self.load_index()?;
        let mut broken = Vec::new();

        for (hash, asset) in &index.assets {
            let p = Path::new(&asset.file_path);
            if !p.exists() {
                broken.push((hash.clone(), format!("File not found: {}", asset.file_path)));
                continue;
            }
            match std::fs::metadata(p) {
                Ok(meta) => {
                    if meta.len() != asset.file_size_bytes {
                        broken.push((
                            hash.clone(),
                            format!(
                                "Size mismatch: recorded {} bytes, actual {} bytes",
                                asset.file_size_bytes,
                                meta.len()
                            ),
                        ));
                        continue;
                    }
                }
                Err(e) => {
                    broken.push((
                        hash.clone(),
                        format!("Cannot stat file '{}': {}", asset.file_path, e),
                    ));
                    continue;
                }
            }
            if full_rehash {
                match Self::hash_file(p) {
                    Ok(actual_hash) => {
                        if actual_hash != *hash {
                            broken.push((
                                hash.clone(),
                                format!("Hash mismatch: expected {}, actual {}", hash, actual_hash),
                            ));
                        }
                    }
                    Err(e) => {
                        broken.push((
                            hash.clone(),
                            format!("Cannot hash file '{}': {}", asset.file_path, e),
                        ));
                    }
                }
            }
        }

        Ok(broken)
    }

    /// Relinks file paths when footage moves to a new drive/directory.
    pub fn relink_paths(&self, old_prefix: &str, new_prefix: &str) -> Result<usize> {
        let mut index = self.load_index()?;
        let mut updated = 0;
        let old_base = Path::new(old_prefix);
        let new_base = Path::new(new_prefix);

        for asset in index.assets.values_mut() {
            if let Ok(rel) = Path::new(&asset.file_path).strip_prefix(old_base) {
                let candidate = new_base.join(rel);
                if candidate.exists() {
                    let canonical = candidate.canonicalize().unwrap_or(candidate);
                    asset.file_path = canonical.to_string_lossy().to_string();
                    updated += 1;
                }
            }
        }

        if updated > 0 {
            self.save_index(&index)?;
        }
        Ok(updated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn test_vault_cache_verify_and_relink() {
        let dir = std::env::temp_dir().join(format!("vit_vault_test_{}", Uuid::new_v4()));
        let dir_old = dir.join("old");
        let dir_new = dir.join("new");
        std::fs::create_dir_all(&dir_old).unwrap();
        std::fs::create_dir_all(&dir_new).unwrap();
        std::fs::create_dir_all(dir.join(".v-git")).unwrap();

        let media_old = dir_old.join("clip.mov");
        std::fs::write(&media_old, b"VIDEO_DATA_BYTES").unwrap();

        let vm = VaultManager::new(&dir);
        let mut idx = vm.load_index().unwrap();
        let (asset1, changed1) = VaultManager::get_or_ingest_cached(&mut idx, &media_old).unwrap();
        assert!(changed1);
        let (asset2, changed2) = VaultManager::get_or_ingest_cached(&mut idx, &media_old).unwrap();
        assert!(!changed2);
        assert_eq!(asset1.hash, asset2.hash);
        vm.save_index(&idx).unwrap();

        assert!(vm.verify_integrity(true).unwrap().is_empty());

        // Move file and verify broken detection + relink
        let media_new = dir_new.join("clip.mov");
        std::fs::rename(&media_old, &media_new).unwrap();
        assert_eq!(vm.verify_integrity(false).unwrap().len(), 1);

        let old_canon = dir_old.canonicalize().unwrap();
        let count = vm
            .relink_paths(&old_canon.to_string_lossy(), &dir_new.to_string_lossy())
            .unwrap();
        assert_eq!(count, 1);
        assert!(vm.verify_integrity(true).unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
