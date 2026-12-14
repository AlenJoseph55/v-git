use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Canonical full timeline snapshot representing state at a commit.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Snapshot {
    pub version: u32,
    pub timeline_name: String,
    pub frame_rate: f64,
    pub start_timecode: String,
    pub tracks: BTreeMap<String, Track>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Track {
    pub track_type: String, // "video" or "audio"
    pub index: u32,
    pub items: Vec<ClipItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ClipItem {
    pub id: String, // Permanent VIT UUID
    pub source_hash: String,
    pub name: String,
    pub in_frame: i64,
    pub out_frame: i64,
    pub record_frame: i64,
    pub duration_frames: i64,
    pub after: Option<String>,      // Preceding clip UUID on same track
    pub split_from: Option<String>, // Parent UUID if split
}

/// Derived operation for diff display and 3-way merge
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DerivedOperation {
    pub op: String, // "insert_clip", "remove_clip", "move_clip", "trim_clip", "split_clip"
    pub clip_id: String,
    pub track: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_frame: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub out_frame: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record_frame: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_frames: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_ids: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub split_at_frame: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitMeta {
    pub id: String,
    pub parent_ids: Vec<String>,
    pub author: String,
    pub message: String,
    pub timestamp: DateTime<Utc>,
    pub snapshot_hash: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidecar_file: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct VaultIndex {
    pub version: u32,
    pub assets: BTreeMap<String, VaultAsset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultAsset {
    pub hash: String,
    pub file_path: String,
    pub file_size_bytes: u64,
    pub last_modified_timestamp: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoConfig {
    pub version: u32,
    pub user_name: String,
    pub default_branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adapter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_file: Option<String>,
}

impl Default for RepoConfig {
    fn default() -> Self {
        Self {
            version: 1,
            user_name: "Editor".to_string(),
            default_branch: "main".to_string(),
            adapter: None,
            project_file: None,
        }
    }
}
