use std::collections::{BTreeMap, BTreeSet};

use crate::model::{ClipItem, DerivedOperation, Snapshot};

pub struct SnapshotDiffer;

impl SnapshotDiffer {
    pub fn diff(parent: Option<&Snapshot>, current: &Snapshot) -> Vec<DerivedOperation> {
        let mut ops = Vec::new();

        let empty_tracks = BTreeMap::new();
        let parent_tracks = parent.map(|p| &p.tracks).unwrap_or(&empty_tracks);

        // Collect all track keys from both snapshots
        let mut all_tracks = BTreeSet::new();
        for k in parent_tracks.keys() {
            all_tracks.insert(k.clone());
        }
        for k in current.tracks.keys() {
            all_tracks.insert(k.clone());
        }

        for track_id in all_tracks {
            let p_track = parent_tracks.get(&track_id);
            let c_track = current.tracks.get(&track_id);

            let p_items: Vec<&ClipItem> = p_track
                .map(|t| t.items.iter().collect())
                .unwrap_or_default();
            let c_items: Vec<&ClipItem> = c_track
                .map(|t| t.items.iter().collect())
                .unwrap_or_default();

            let mut p_map: BTreeMap<&str, &ClipItem> = BTreeMap::new();
            for item in &p_items {
                p_map.insert(&item.id, item);
            }

            let mut c_map: BTreeMap<&str, &ClipItem> = BTreeMap::new();
            for item in &c_items {
                c_map.insert(&item.id, item);
            }

            let mut emitted_split_parents = BTreeSet::new();

            // Check for removals & splits
            for p_item in &p_items {
                if !c_map.contains_key(p_item.id.as_str()) {
                    let split_children: Vec<&ClipItem> = c_items
                        .iter()
                        .filter(|it| it.split_from.as_deref() == Some(&p_item.id))
                        .copied()
                        .collect();

                    if split_children.len() >= 2 {
                        emitted_split_parents.insert(p_item.id.as_str());
                        ops.push(DerivedOperation {
                            op: "split_clip".to_string(),
                            clip_id: p_item.id.clone(),
                            track: track_id.clone(),
                            source_hash: Some(p_item.source_hash.clone()),
                            after: None,
                            in_frame: None,
                            out_frame: None,
                            record_frame: None,
                            duration_frames: None,
                            new_ids: Some(split_children.iter().map(|c| c.id.clone()).collect()),
                            split_at_frame: Some(split_children[0].duration_frames),
                        });
                    } else {
                        ops.push(DerivedOperation {
                            op: "remove_clip".to_string(),
                            clip_id: p_item.id.clone(),
                            track: track_id.clone(),
                            source_hash: Some(p_item.source_hash.clone()),
                            after: None,
                            in_frame: None,
                            out_frame: None,
                            record_frame: None,
                            duration_frames: None,
                            new_ids: None,
                            split_at_frame: None,
                        });
                    }
                }
            }

            // Build surviving predecessor maps to distinguish true moves from upstream insert/delete shifts
            let p_surviving: Vec<&str> = p_items
                .iter()
                .filter(|it| c_map.contains_key(it.id.as_str()))
                .map(|it| it.id.as_str())
                .collect();
            let c_surviving: Vec<&str> = c_items
                .iter()
                .filter(|it| p_map.contains_key(it.id.as_str()))
                .map(|it| it.id.as_str())
                .collect();

            let mut p_prev_surviving: BTreeMap<&str, Option<&str>> = BTreeMap::new();
            for (idx, id) in p_surviving.iter().enumerate() {
                p_prev_surviving.insert(*id, idx.checked_sub(1).map(|i| p_surviving[i]));
            }
            let mut c_prev_surviving: BTreeMap<&str, Option<&str>> = BTreeMap::new();
            for (idx, id) in c_surviving.iter().enumerate() {
                c_prev_surviving.insert(*id, idx.checked_sub(1).map(|i| c_surviving[i]));
            }

            // Check for additions, trims, and true moves
            for c_item in &c_items {
                match p_map.get(c_item.id.as_str()) {
                    None => {
                        if let Some(parent_id) = c_item.split_from.as_deref() {
                            if emitted_split_parents.contains(parent_id) {
                                continue;
                            }
                        }
                        ops.push(DerivedOperation {
                            op: "insert_clip".to_string(),
                            clip_id: c_item.id.clone(),
                            track: track_id.clone(),
                            source_hash: Some(c_item.source_hash.clone()),
                            after: c_item.after.clone(),
                            in_frame: Some(c_item.in_frame),
                            out_frame: Some(c_item.out_frame),
                            record_frame: Some(c_item.record_frame),
                            duration_frames: Some(c_item.duration_frames),
                            new_ids: None,
                            split_at_frame: None,
                        });
                    }
                    Some(p_item) => {
                        // Check trim
                        if p_item.in_frame != c_item.in_frame
                            || p_item.out_frame != c_item.out_frame
                        {
                            ops.push(DerivedOperation {
                                op: "trim_clip".to_string(),
                                clip_id: c_item.id.clone(),
                                track: track_id.clone(),
                                source_hash: Some(c_item.source_hash.clone()),
                                after: None,
                                in_frame: Some(c_item.in_frame),
                                out_frame: Some(c_item.out_frame),
                                record_frame: Some(c_item.record_frame),
                                duration_frames: Some(c_item.duration_frames),
                                new_ids: None,
                                split_at_frame: None,
                            });
                        }

                        // Check true move (relative order among surviving clips changed)
                        if p_prev_surviving.get(c_item.id.as_str())
                            != c_prev_surviving.get(c_item.id.as_str())
                        {
                            ops.push(DerivedOperation {
                                op: "move_clip".to_string(),
                                clip_id: c_item.id.clone(),
                                track: track_id.clone(),
                                source_hash: Some(c_item.source_hash.clone()),
                                after: c_item.after.clone(),
                                in_frame: None,
                                out_frame: None,
                                record_frame: Some(c_item.record_frame),
                                duration_frames: None,
                                new_ids: None,
                                split_at_frame: None,
                            });
                        }
                    }
                }
            }
        }

        ops
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Track;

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
    fn test_diff_detects_insertion_and_trim() {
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

        let snap_parent = create_test_snapshot(vec![item1.clone()]);

        let mut item1_trimmed = item1.clone();
        item1_trimmed.in_frame = 20;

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

        let snap_child = create_test_snapshot(vec![item1_trimmed, item2]);

        let ops = SnapshotDiffer::diff(Some(&snap_parent), &snap_child);
        assert_eq!(ops.len(), 2);

        let trim_op = ops.iter().find(|o| o.op == "trim_clip").unwrap();
        assert_eq!(trim_op.clip_id, "uuid-1");
        assert_eq!(trim_op.in_frame, Some(20));

        let insert_op = ops.iter().find(|o| o.op == "insert_clip").unwrap();
        assert_eq!(insert_op.clip_id, "uuid-2");
        assert_eq!(insert_op.after, Some("uuid-1".to_string()));
    }
}
