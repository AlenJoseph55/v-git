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

        // Index ops by (track, clip_id) so cross-track moves (remove on V1 + insert on V2) don't self-conflict
        let mut map_a: BTreeMap<(&str, &str), Vec<&DerivedOperation>> = BTreeMap::new();
        for op in &ops_a {
            map_a
                .entry((op.track.as_str(), op.clip_id.as_str()))
                .or_default()
                .push(op);
        }

        let mut map_b: BTreeMap<(&str, &str), Vec<&DerivedOperation>> = BTreeMap::new();
        for op in &ops_b {
            map_b
                .entry((op.track.as_str(), op.clip_id.as_str()))
                .or_default()
                .push(op);
        }

        let mut touched_keys = BTreeSet::new();
        for key in map_a.keys() {
            touched_keys.insert(*key);
        }
        for key in map_b.keys() {
            touched_keys.insert(*key);
        }

        // Conflict detection phase
        for key @ (_track, clip_id) in &touched_keys {
            let a_ops = map_a.get(key);
            let b_ops = map_b.get(key);

            if let (Some(a_list), Some(b_list)) = (a_ops, b_ops) {
                for op_a in a_list {
                    for op_b in b_list {
                        // Case 1: Conflicting trims on the same clip
                        if op_a.op == "trim_clip"
                            && op_b.op == "trim_clip"
                            && (op_a.in_frame != op_b.in_frame || op_a.out_frame != op_b.out_frame)
                        {
                            conflicts.push(MergeConflict {
                                clip_id: clip_id.to_string(),
                                description: "Both branches trimmed the same clip differently"
                                    .to_string(),
                                branch_a_op: Some((*op_a).clone()),
                                branch_b_op: Some((*op_b).clone()),
                            });
                        }

                        // Case 2: Delete or Split vs Modify
                        if (op_a.op == "remove_clip" && op_b.op != "remove_clip")
                            || (op_b.op == "remove_clip" && op_a.op != "remove_clip")
                        {
                            conflicts.push(MergeConflict {
                                clip_id: clip_id.to_string(),
                                description:
                                    "One branch deleted a clip while the other modified it"
                                        .to_string(),
                                branch_a_op: Some((*op_a).clone()),
                                branch_b_op: Some((*op_b).clone()),
                            });
                        } else if (op_a.op == "split_clip" && op_b.op != "split_clip")
                            || (op_b.op == "split_clip" && op_a.op != "split_clip")
                            || (op_a.op == "split_clip"
                                && op_b.op == "split_clip"
                                && op_a.split_at_frame != op_b.split_at_frame)
                        {
                            conflicts.push(MergeConflict {
                                clip_id: clip_id.to_string(),
                                description:
                                    "One branch split a clip while the other modified or split it differently"
                                        .to_string(),
                                branch_a_op: Some((*op_a).clone()),
                                branch_b_op: Some((*op_b).clone()),
                            });
                        }

                        // Case 3: Conflicting moves (moved to different neighbors)
                        if op_a.op == "move_clip"
                            && op_b.op == "move_clip"
                            && op_a.after != op_b.after
                        {
                            conflicts.push(MergeConflict {
                                clip_id: clip_id.to_string(),
                                description:
                                    "Both branches moved the same clip to different locations"
                                        .to_string(),
                                branch_a_op: Some((*op_a).clone()),
                                branch_b_op: Some((*op_b).clone()),
                            });
                        }
                    }
                }
            }
        }

        // Case 4: Divergent cross-track moves (same clip_id inserted on different tracks in A vs B)
        for op_a in ops_a.iter().filter(|o| o.op == "insert_clip") {
            for op_b in ops_b.iter().filter(|o| o.op == "insert_clip") {
                if op_a.clip_id == op_b.clip_id && op_a.track != op_b.track {
                    conflicts.push(MergeConflict {
                        clip_id: op_a.clip_id.clone(),
                        description: format!(
                            "Both branches moved the same clip to different tracks ({} vs {})",
                            op_a.track, op_b.track
                        ),
                        branch_a_op: Some(op_a.clone()),
                        branch_b_op: Some(op_b.clone()),
                    });
                }
            }
        }

        if !conflicts.is_empty() {
            return Err(conflicts);
        }

        // Auto-merge phase: Start from Branch A and apply non-conflicting additions/edits from Branch B
        let mut merged = branch_a.clone();

        for op_b in &ops_b {
            let b_track_meta = branch_b.tracks.get(&op_b.track);
            let track_entry = merged
                .tracks
                .entry(op_b.track.clone())
                .or_insert_with(|| Track {
                    track_type: b_track_meta
                        .map(|t| t.track_type.clone())
                        .unwrap_or_else(|| {
                            if op_b.track.starts_with('A') {
                                "audio".to_string()
                            } else {
                                "video".to_string()
                            }
                        }),
                    index: b_track_meta.map(|t| t.index).unwrap_or(1),
                    items: Vec::new(),
                });

            match op_b.op.as_str() {
                "insert_clip" => {
                    if !track_entry.items.iter().any(|it| it.id == op_b.clip_id) {
                        let new_item = b_track_meta
                            .and_then(|t| t.items.iter().find(|it| it.id == op_b.clip_id))
                            .cloned()
                            .unwrap_or_else(|| ClipItem {
                                id: op_b.clip_id.clone(),
                                source_hash: op_b.source_hash.clone().unwrap_or_default(),
                                name: format!(
                                    "Clip-{}",
                                    &op_b.clip_id[..8.min(op_b.clip_id.len())]
                                ),
                                in_frame: op_b.in_frame.unwrap_or(0),
                                out_frame: op_b.out_frame.unwrap_or(100),
                                record_frame: op_b.record_frame.unwrap_or(0),
                                duration_frames: op_b.duration_frames.unwrap_or(100),
                                after: op_b.after.clone(),
                                split_from: None,
                            });

                        insert_after_neighbor(
                            &mut track_entry.items,
                            new_item,
                            op_b.after.as_deref(),
                        );
                    }
                }
                "trim_clip" => {
                    let key = (op_b.track.as_str(), op_b.clip_id.as_str());
                    let a_trimmed = map_a
                        .get(&key)
                        .map(|ops| ops.iter().any(|o| o.op == "trim_clip"))
                        .unwrap_or(false);
                    if !a_trimmed {
                        if let Some(item) = track_entry
                            .items
                            .iter_mut()
                            .find(|it| it.id == op_b.clip_id)
                        {
                            if let Some(in_f) = op_b.in_frame {
                                item.in_frame = in_f;
                            }
                            if let Some(out_f) = op_b.out_frame {
                                item.out_frame = out_f;
                            }
                            if let Some(dur) = op_b.duration_frames {
                                item.duration_frames = dur;
                            }
                        }
                    }
                }
                "move_clip" => {
                    let key = (op_b.track.as_str(), op_b.clip_id.as_str());
                    let a_moved = map_a
                        .get(&key)
                        .map(|ops| ops.iter().any(|o| o.op == "move_clip"))
                        .unwrap_or(false);
                    if !a_moved {
                        if let Some(pos) = track_entry
                            .items
                            .iter()
                            .position(|it| it.id == op_b.clip_id)
                        {
                            let mut item = track_entry.items.remove(pos);
                            item.record_frame = 0;
                            insert_after_neighbor(
                                &mut track_entry.items,
                                item,
                                op_b.after.as_deref(),
                            );
                        }
                    }
                }
                "split_clip" => {
                    let key = (op_b.track.as_str(), op_b.clip_id.as_str());
                    if !map_a.contains_key(&key) {
                        if let (Some(pos), Some(new_ids)) = (
                            track_entry
                                .items
                                .iter()
                                .position(|it| it.id == op_b.clip_id),
                            &op_b.new_ids,
                        ) {
                            let children: Vec<ClipItem> = new_ids
                                .iter()
                                .filter_map(|cid| {
                                    b_track_meta
                                        .and_then(|t| t.items.iter().find(|it| it.id == *cid))
                                        .cloned()
                                })
                                .collect();
                            if !children.is_empty() {
                                track_entry.items.splice(pos..=pos, children);
                            }
                        }
                    }
                }
                "remove_clip"
                    if !map_a.contains_key(&(op_b.track.as_str(), op_b.clip_id.as_str())) =>
                {
                    track_entry.items.retain(|it| it.id != op_b.clip_id);
                }
                _ => {}
            }
        }

        // Re-normalize 'after' neighbor pointers and prevent overlaps while preserving gaps
        for track in merged.tracks.values_mut() {
            let mut prev_id = None;
            let mut prev_end = 0_i64;
            for item in &mut track.items {
                item.after = prev_id.clone();
                if item.record_frame < prev_end {
                    item.record_frame = prev_end;
                }
                prev_end = item.record_frame + item.duration_frames;
                prev_id = Some(item.id.clone());
            }
        }

        Ok(merged)
    }
}

fn insert_after_neighbor(items: &mut Vec<ClipItem>, item: ClipItem, after: Option<&str>) {
    match after {
        None => items.insert(0, item),
        Some(after_id) => {
            if let Some(pos) = items.iter().position(|it| it.id == after_id) {
                items.insert(pos + 1, item);
            } else {
                items.push(item);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_snapshot(items: Vec<ClipItem>) -> Snapshot {
        let mut tracks = BTreeMap::new();
        tracks.insert(
            "V1".to_string(),
            Track {
                track_type: "video".to_string(),
                index: 1,
                items,
            },
        );
        Snapshot {
            version: 1,
            timeline_name: "Test".to_string(),
            frame_rate: 24.0,
            start_timecode: "01:00:00:00".to_string(),
            tracks,
        }
    }

    #[test]
    fn test_merge_independent_additions() {
        let item1 = ClipItem {
            id: "uuid-1".to_string(),
            source_hash: "blake3:hash1".to_string(),
            name: "Clip 1".to_string(),
            in_frame: 0,
            out_frame: 100,
            record_frame: 0,
            duration_frames: 100,
            after: None,
            split_from: None,
        };

        let base = create_test_snapshot(vec![item1.clone()]);

        // Branch A trims item 1
        let mut item1_trimmed = item1.clone();
        item1_trimmed.in_frame = 10;
        let branch_a = create_test_snapshot(vec![item1_trimmed]);

        // Branch B appends item 2
        let item2 = ClipItem {
            id: "uuid-2".to_string(),
            source_hash: "blake3:hash2".to_string(),
            name: "Clip 2".to_string(),
            in_frame: 0,
            out_frame: 50,
            record_frame: 100,
            duration_frames: 50,
            after: Some("uuid-1".to_string()),
            split_from: None,
        };
        let branch_b = create_test_snapshot(vec![item1.clone(), item2]);

        let merged = ThreeWayMerger::merge(&base, &branch_a, &branch_b).expect("Should auto-merge");
        let v1_items = &merged.tracks["V1"].items;

        assert_eq!(v1_items.len(), 2);
        assert_eq!(v1_items[0].id, "uuid-1");
        assert_eq!(v1_items[0].in_frame, 10); // Branch A's trim preserved
        assert_eq!(v1_items[1].id, "uuid-2"); // Branch B's insertion merged
        assert_eq!(v1_items[1].after, Some("uuid-1".to_string()));
    }

    #[test]
    fn test_merge_move_and_trim_auto_merges() {
        let mk = |id: &str, rec: i64, after: Option<&str>| ClipItem {
            id: id.to_string(),
            source_hash: "blake3:h".to_string(),
            name: id.to_string(),
            in_frame: 0,
            out_frame: 49,
            record_frame: rec,
            duration_frames: 50,
            after: after.map(String::from),
            split_from: None,
        };
        let base = create_test_snapshot(vec![mk("c1", 0, None), mk("c2", 50, Some("c1"))]);

        // Branch A trims c2
        let mut c2_trimmed = mk("c2", 50, Some("c1"));
        c2_trimmed.in_frame = 5;
        c2_trimmed.duration_frames = 45;
        let branch_a = create_test_snapshot(vec![mk("c1", 0, None), c2_trimmed]);

        // Branch B moves c2 to head (before c1)
        let branch_b = create_test_snapshot(vec![mk("c2", 0, None), mk("c1", 50, Some("c2"))]);

        let merged = ThreeWayMerger::merge(&base, &branch_a, &branch_b)
            .expect("Trim + move on same clip should auto-merge");
        let items = &merged.tracks["V1"].items;
        assert_eq!(items[0].id, "c2");
        assert_eq!(items[0].in_frame, 5);
        assert_eq!(items[0].record_frame, 0);
        assert_eq!(items[1].id, "c1");
        assert_eq!(items[1].record_frame, 45);
    }

    #[test]
    fn test_merge_identical_cross_track_move_auto_merges() {
        let mk = |id: &str| ClipItem {
            id: id.to_string(),
            source_hash: "blake3:h".to_string(),
            name: id.to_string(),
            in_frame: 0,
            out_frame: 49,
            record_frame: 0,
            duration_frames: 50,
            after: None,
            split_from: None,
        };
        let base = create_test_snapshot(vec![mk("c1")]);

        // Both branches move c1 from V1 to V2
        let mut tracks = BTreeMap::new();
        tracks.insert(
            "V1".to_string(),
            Track {
                track_type: "video".to_string(),
                index: 1,
                items: Vec::new(),
            },
        );
        tracks.insert(
            "V2".to_string(),
            Track {
                track_type: "video".to_string(),
                index: 2,
                items: vec![mk("c1")],
            },
        );
        let moved = Snapshot {
            version: 1,
            timeline_name: "Test".to_string(),
            frame_rate: 24.0,
            start_timecode: "01:00:00:00".to_string(),
            tracks,
        };

        let merged = ThreeWayMerger::merge(&base, &moved, &moved)
            .expect("Identical cross-track move should not conflict");
        assert!(merged.tracks["V1"].items.is_empty());
        assert_eq!(merged.tracks["V2"].items.len(), 1);
    }

    #[test]
    fn test_merge_split_vs_modify_conflicts() {
        let item1 = ClipItem {
            id: "uuid-1".to_string(),
            source_hash: "blake3:h1".to_string(),
            name: "Clip 1".to_string(),
            in_frame: 0,
            out_frame: 99,
            record_frame: 0,
            duration_frames: 100,
            after: None,
            split_from: None,
        };
        let base = create_test_snapshot(vec![item1.clone()]);

        let mut trimmed = item1.clone();
        trimmed.in_frame = 10;
        let branch_a = create_test_snapshot(vec![trimmed]);

        let p1 = ClipItem {
            id: "uuid-1a".to_string(),
            source_hash: "blake3:h1".to_string(),
            name: "Clip 1a".to_string(),
            in_frame: 0,
            out_frame: 49,
            record_frame: 0,
            duration_frames: 50,
            after: None,
            split_from: Some("uuid-1".to_string()),
        };
        let p2 = ClipItem {
            id: "uuid-1b".to_string(),
            source_hash: "blake3:h1".to_string(),
            name: "Clip 1b".to_string(),
            in_frame: 50,
            out_frame: 99,
            record_frame: 50,
            duration_frames: 50,
            after: Some("uuid-1a".to_string()),
            split_from: Some("uuid-1".to_string()),
        };
        let branch_b = create_test_snapshot(vec![p1, p2]);

        let err = ThreeWayMerger::merge(&base, &branch_a, &branch_b).unwrap_err();
        assert!(!err.is_empty());
    }
}
