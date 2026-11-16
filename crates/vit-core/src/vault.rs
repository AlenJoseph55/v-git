use anyhow::{Context, Result};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::model::{VaultAsset, VaultIndex};

pub struct VaultManager {
    vault_file: PathBuf,
}

impl VaultManager {
    pub fn new(repo_root: &Path) -> Self {
        Self {
            vault_file: repo_root.join(".vit").join("vault.json"),
        }
    }

    /// Computes BLAKE3 hash of a file using fast streaming.
    pub fn hash_file(path: &Path) -> Result<String> {
        let mut file = File::open(path)
            .with_context(|| format!("Failed to open file for hashing: {}", path.display()))?;
        let mut hasher = blake3::Hasher::new();
        let mut buffer = [0u8; 1024 * 1024]; // 1MB buffer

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
        if let Some(parent) = self.vault_file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let content = serde_json::to_string_pretty(index)?;
        std::fs::write(&self.vault_file, content)?;
        Ok(())
    }

    /// Ingests a media file into the vault by reference without copying.
    pub fn ingest_file(&self, path: &Path) -> Result<VaultAsset> {
        let canonical_path = path.canonicalize()
            .with_context(|| format!("Cannot resolve canonical path for: {}", path.display()))?;
        let metadata = std::fs::metadata(&canonical_path)?;
        let size = metadata.len();
        let mtime = metadata
            .modified()
            .unwrap_or(SystemTime::UNIX_EPOCH)
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64();

        let hash = Self::hash_file(&canonical_path)?;

        let asset = VaultAsset {
            hash: hash.clone(),
            file_path: canonical_path.to_string_lossy().to_string(),
            file_size_bytes: size,
            last_modified_timestamp: mtime,
        };

        let mut index = self.load_index()?;
        index.assets.insert(hash, asset.clone());
        self.save_index(&index)?;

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
            if let Ok(meta) = std::fs::metadata(p) {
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
            if full_rehash {
                if let Ok(actual_hash) = Self::hash_file(p) {
                    if actual_hash != *hash {
                        broken.push((
                            hash.clone(),
                            format!("Hash mismatch: expected {}, actual {}", hash, actual_hash),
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

        for asset in index.assets.values_mut() {
            if asset.file_path.starts_with(old_prefix) {
                let suffix = &asset.file_path[old_prefix.len()..];
                let new_path = format!("{}{}", new_prefix, suffix);
                if Path::new(&new_path).exists() {
                    asset.file_path = new_path;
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
