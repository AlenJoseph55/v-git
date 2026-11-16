use std::collections::{BTreeMap, BTreeSet};

use crate::diff::SnapshotDiffer;
use crate::model::{ClipItem, DerivedOperation, Snapshot, Track};

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct MergeConflict {
    pub clip_id: String,
    pub description: String,
    pub branch_a_op: Option<DerivedOperation>,
    pub branch_b_op: Option<DerivedOperation>,
}

pub struct ThreeWayMerger;

impl ThreeWayMerger {
    pub fn merge(
        base: &Snapshot,
        branch_a: &Snapshot,
        branch_b: &Snapshot,
    ) -> Result<Snapshot, Vec<MergeConflict>> {
        let ops_a = SnapshotDiffer::diff(Some(base), branch_a);
        let ops_b = SnapshotDiffer::diff(Some(base), branch_b);

        let mut conflicts = Vec::new();

        // Index ops by clip_id
        let mut map_a: BTreeMap<&str, Vec<&DerivedOperation>> = BTreeMap::new();
        for op in &ops_a {
            map_a.entry(&op.clip_id).or_default().push(op);
        }

        let mut map_b: BTreeMap<&str, Vec<&DerivedOperation>> = BTreeMap::new();
        for op in &ops_b {
            map_b.entry(&op.clip_id).or_default().push(op);
        }

        let mut touched_clips = BTreeSet::new();
        for id in map_a.keys() {
            touched_clips.insert(*id);
        }
        for id in map_b.keys() {
            touched_clips.insert(*id);
        }

        // Conflict detection phase
        for clip_id in &touched_clips {
            let a_ops = map_a.get(clip_id);
            let b_ops = map_b.get(clip_id);

            if let (Some(a_list), Some(b_list)) = (a_ops, b_ops) {
                for op_a in a_list {
                    for op_b in b_list {
                        // Case 1: Conflicting trims on the same clip
                        if op_a.op == "trim_clip" && op_b.op == "trim_clip" {
                            if op_a.in_frame != op_b.in_frame || op_a.out_frame != op_b.out_frame {
                                conflicts.push(MergeConflict {
                                    clip_id: clip_id.to_string(),
                                    description: "Both branches trimmed the same clip differently".to_string(),
                                    branch_a_op: Some((*op_a).clone()),
                                    branch_b_op: Some((*op_b).clone()),
                                });
                            }
                        }

                        // Case 2: Delete vs Modify
                        if (op_a.op == "remove_clip" && op_b.op != "remove_clip")
                            || (op_b.op == "remove_clip" && op_a.op != "remove_clip")
                        {
                            conflicts.push(MergeConflict {
                                clip_id: clip_id.to_string(),
                                description: "One branch deleted a clip while the other modified it".to_string(),
                                branch_a_op: Some((*op_a).clone()),
                                branch_b_op: Some((*op_b).clone()),
                            });
                        }

                        // Case 3: Conflicting moves (moved to different neighbors)
                        if op_a.op == "move_clip" && op_b.op == "move_clip" && op_a.after != op_b.after {
                            conflicts.push(MergeConflict {
                                clip_id: clip_id.to_string(),
                                description: "Both branches moved the same clip to different locations".to_string(),
                                branch_a_op: Some((*op_a).clone()),
                                branch_b_op: Some((*op_b).clone()),
                            });
                        }
                    }
                }
            }
        }

        if !conflicts.is_empty() {
            return Err(conflicts);
        }

        // Auto-merge phase: Start from Branch A and apply non-conflicting additions/edits from Branch B
        let mut merged = branch_a.clone();

        for op_b in &ops_b {
            let track_entry = merged.tracks.entry(op_b.track.clone()).or_insert_with(|| Track {
                track_type: "video".to_string(),
                index: 1,
                items: Vec::new(),
            });

            match op_b.op.as_str() {
                "insert_clip" => {
                    // Only insert if not already present in Branch A
                    if !track_entry.items.iter().any(|it| it.id == op_b.clip_id) {
                        let new_item = ClipItem {
                            id: op_b.clip_id.clone(),
                            source_hash: op_b.source_hash.clone().unwrap_or_default(),
                            name: format!("Clip-{}", &op_b.clip_id[..8.min(op_b.clip_id.len())]),
                            in_frame: op_b.in_frame.unwrap_or(0),
                            out_frame: op_b.out_frame.unwrap_or(100),
                            record_frame: op_b.record_frame.unwrap_or(0),
                            duration_frames: op_b.duration_frames.unwrap_or(100),
                            after: op_b.after.clone(),
                            split_from: None,
                        };

                        // Insert after the anchor neighbor if found, else append
                        let mut inserted = false;
                        if let Some(after_id) = &op_b.after {
                            if let Some(pos) = track_entry.items.iter().position(|it| it.id == *after_id) {
                                track_entry.items.insert(pos + 1, new_item.clone());
                                inserted = true;
                            }
                        }
                        if !inserted {
                            track_entry.items.push(new_item);
                        }
                    }
                }
                "trim_clip" => {
                    // If op was not touched by Branch A, apply Branch B's trim
                    if !map_a.contains_key(op_b.clip_id.as_str()) {
                        if let Some(item) = track_entry.items.iter_mut().find(|it| it.id == op_b.clip_id) {
                            if let Some(in_f) = op_b.in_frame {
                                item.in_frame = in_f;
                            }
                            if let Some(out_f) = op_b.out_frame {
                                item.out_frame = out_f;
                            }
                            item.duration_frames = item.out_frame - item.in_frame;
                        }
                    }
                }
                "remove_clip" => {
                    if !map_a.contains_key(op_b.clip_id.as_str()) {
                        track_entry.items.retain(|it| it.id != op_b.clip_id);
                    }
                }
                _ => {}
            }
        }

        // Re-normalize 'after' neighbor pointers in merged tracks
        for track in merged.tracks.values_mut() {
            let mut prev_id = None;
            for item in &mut track.items {
                item.after = prev_id.clone();
                prev_id = Some(item.id.clone());
            }
        }

        Ok(merged)
    }
}
