use anyhow::{bail, Context, Result};
use roxmltree::{Document, Node};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;
use uuid::Uuid;

use crate::model::{ClipItem, Snapshot, Track, VaultIndex};
use crate::repo::atomic_copy;
use crate::vault::VaultManager;

struct ProducerInfo {
    props: HashMap<String, String>,
    in_attr: Option<String>,
    out_attr: Option<String>,
}

pub struct KdenliveAdapter;

impl KdenliveAdapter {
    pub fn parse_to_snapshot(
        vit_dir: &Path,
        kdenlive_path: &Path,
        parent_snapshot: Option<&Snapshot>,
    ) -> Result<Snapshot> {
        if !kdenlive_path.exists() {
            bail!(
                "Kdenlive project file not found: {}",
                kdenlive_path.display()
            );
        }

        let xml_text = fs::read_to_string(kdenlive_path)
            .with_context(|| format!("Failed to read {}", kdenlive_path.display()))?;
        let doc = Document::parse(&xml_text)
            .with_context(|| format!("Failed to parse MLT XML in {}", kdenlive_path.display()))?;

        let root = doc.root_element();
        if root.tag_name().name() != "mlt" {
            bail!(
                "Expected <mlt> root element in {}, got <{}>",
                kdenlive_path.display(),
                root.tag_name().name()
            );
        }

        let project_dir = kdenlive_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let mlt_root = match root.attribute("root").filter(|s| !s.is_empty()) {
            Some(r) => {
                let rp = Path::new(r);
                if rp.is_absolute() {
                    rp.to_path_buf()
                } else {
                    project_dir.join(rp)
                }
            }
            None => project_dir,
        };

        // 1. Frame rate from <profile>
        let mut fps = 24.0_f64;
        if let Some(profile) = root.children().find(|n| n.has_tag_name("profile")) {
            let num: f64 = profile
                .attribute("frame_rate_num")
                .and_then(|v| v.parse().ok())
                .unwrap_or(24.0);
            let den: f64 = profile
                .attribute("frame_rate_den")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1.0);
            if den > 0.0 {
                fps = (num / den * 1000.0).round() / 1000.0;
            }
        }

        // 2. Index <producer>, <chain>, <playlist>, <tractor>
        let mut producers: HashMap<String, ProducerInfo> = HashMap::new();
        let mut playlists: HashMap<String, Node> = HashMap::new();
        let mut tractors: HashMap<String, Node> = HashMap::new();
        let mut tractor_list: Vec<Node> = Vec::new();

        for child in root.children().filter(|n| n.is_element()) {
            let tag = child.tag_name().name();
            if let Some(id) = child.attribute("id") {
                match tag {
                    "producer" | "chain" => {
                        producers.insert(
                            id.to_string(),
                            ProducerInfo {
                                props: collect_props(child),
                                in_attr: child.attribute("in").map(String::from),
                                out_attr: child.attribute("out").map(String::from),
                            },
                        );
                    }
                    "playlist" => {
                        playlists.insert(id.to_string(), child);
                    }
                    "tractor" => {
                        tractors.insert(id.to_string(), child);
                        tractor_list.push(child);
                    }
                    _ => {}
                }
            }
        }

        // 3. Find active sequence tractor
        let active_tractor = find_active_sequence_tractor(&tractor_list, &tractors);
        let default_name = kdenlive_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Timeline")
            .to_string();
        let timeline_name = active_tractor
            .and_then(|tr| {
                collect_props(tr)
                    .get("kdenlive:sequenceproperties.name")
                    .cloned()
            })
            .unwrap_or(default_name);

        // 4. Load Vault index cache (IDs are scoped directly to parent_snapshot, never stale global state)
        let repo_root = vit_dir.parent().unwrap_or_else(|| Path::new("."));
        let vault_mgr = VaultManager::new(repo_root);
        let mut vault_index = vault_mgr.load_index().unwrap_or_default();
        let mut vault_dirty = false;

        // 5. Extract tracks
        let mut tracks_data: BTreeMap<String, Track> = BTreeMap::new();
        let mut video_idx = 0_u32;
        let mut audio_idx = 0_u32;
        let mut assigned_global: HashSet<String> = HashSet::new();
        let all_parent_items: Vec<&ClipItem> = parent_snapshot
            .map(|s| s.tracks.values().flat_map(|t| t.items.iter()).collect())
            .unwrap_or_default();

        if let Some(seq) = active_tractor {
            for track_elem in seq.children().filter(|n| n.has_tag_name("track")) {
                let prod_id = track_elem.attribute("producer").unwrap_or("");
                if prod_id.is_empty() || prod_id == "black_track" {
                    continue;
                }

                let mut track_playlists: Vec<Node> = Vec::new();
                let mut is_audio = false;

                if let Some(&pl) = playlists.get(prod_id) {
                    let pl_props = collect_props(pl);
                    is_audio = pl_props
                        .get("kdenlive:audio_track")
                        .map(|s| s == "1")
                        .unwrap_or(false)
                        || track_elem.attribute("hide") == Some("video");
                    track_playlists.push(pl);
                } else if let Some(&sub_tr) = tractors.get(prod_id) {
                    let sub_props = collect_props(sub_tr);
                    is_audio = sub_props
                        .get("kdenlive:audio_track")
                        .map(|s| s == "1")
                        .unwrap_or(false)
                        || track_elem.attribute("hide") == Some("video");
                    for sub_track in sub_tr.children().filter(|n| n.has_tag_name("track")) {
                        let sub_pid = sub_track.attribute("producer").unwrap_or("");
                        if let Some(&pl) = playlists.get(sub_pid) {
                            if pl.children().any(|n| n.has_tag_name("entry")) {
                                track_playlists.push(pl);
                            }
                        }
                    }
                }

                if track_playlists.is_empty()
                    && !tractors.contains_key(prod_id)
                    && !playlists.contains_key(prod_id)
                {
                    continue;
                }

                let (track_id, track_type, track_index) = if is_audio {
                    audio_idx += 1;
                    (format!("A{}", audio_idx), "audio".to_string(), audio_idx)
                } else {
                    video_idx += 1;
                    (format!("V{}", video_idx), "video".to_string(), video_idx)
                };

                let mut raw_items = Vec::new();
                for pl in track_playlists {
                    raw_items.extend(extract_playlist_items(
                        pl,
                        &producers,
                        &mlt_root,
                        fps,
                        &mut vault_index,
                        &mut vault_dirty,
                    ));
                }
                raw_items.sort_by_key(|it| it.record_frame);

                let parent_items = parent_snapshot
                    .and_then(|s| s.tracks.get(&track_id))
                    .map(|t| t.items.as_slice())
                    .unwrap_or(&[]);
                let items = reconcile_track_items(
                    parent_items,
                    &all_parent_items,
                    &mut assigned_global,
                    raw_items,
                );

                tracks_data.insert(
                    track_id,
                    Track {
                        track_type,
                        index: track_index,
                        items,
                    },
                );
            }
        }

        if vault_dirty {
            let _ = vault_mgr.save_index(&vault_index);
        }

        Ok(Snapshot {
            version: 1,
            timeline_name,
            frame_rate: fps,
            start_timecode: "00:00:00:00".to_string(),
            tracks: tracks_data,
        })
    }

    pub fn restore_sidecar(
        sidecar_path: &Path,
        target_project_path: &Path,
        no_reload: bool,
    ) -> Result<()> {
        if !sidecar_path.exists() {
            bail!("Sidecar file not found: {}", sidecar_path.display());
        }

        let is_macos = cfg!(target_os = "macos");
        let mut was_running = false;

        if !no_reload && is_macos {
            was_running = Command::new("pgrep")
                .args(["-xi", "kdenlive"])
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);

            if was_running {
                println!("Closing Kdenlive to reload project...");
                let _ = Command::new("osascript")
                    .args(["-e", "tell application \"kdenlive\" to quit"])
                    .status();

                let mut exited = false;
                for _ in 0..30 {
                    let still_running = Command::new("pgrep")
                        .args(["-xi", "kdenlive"])
                        .output()
                        .map(|o| o.status.success())
                        .unwrap_or(false);
                    if !still_running {
                        exited = true;
                        break;
                    }
                    thread::sleep(Duration::from_millis(250));
                }

                if !exited {
                    bail!("Kdenlive is still running (did you cancel a save prompt?). Aborting restore.");
                }
            }
        }

        atomic_copy(sidecar_path, target_project_path)?;

        if was_running && is_macos {
            let _ = Command::new("open").arg(target_project_path).status();
            println!(
                "Restored '{}' and reopened in Kdenlive.",
                target_project_path.display()
            );
        } else if !is_macos {
            println!(
                "Restored '{}'. Note: if Kdenlive is open, close without saving and reopen the project.",
                target_project_path.display()
            );
        } else {
            println!("Restored '{}'.", target_project_path.display());
        }

        Ok(())
    }
}

struct RawItem {
    name: String,
    source_hash: String,
    in_frame: i64,
    out_frame: i64,
    record_frame: i64,
    duration_frames: i64,
}

fn collect_props(node: Node) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for child in node.children().filter(|n| n.has_tag_name("property")) {
        if let Some(name) = child.attribute("name") {
            let val = child.text().unwrap_or("").trim().to_string();
            map.insert(name.to_string(), val);
        }
    }
    map
}

fn parse_time_to_frames(val: Option<&str>, fps: f64) -> i64 {
    let Some(raw) = val.map(str::trim).filter(|s| !s.is_empty()) else {
        return 0;
    };
    if !raw.contains(':') && !raw.contains(';') {
        return raw.parse::<f64>().map(|v| v as i64).unwrap_or(0);
    }
    let normalized = raw.replace(';', ":");
    let parts: Vec<&str> = normalized.split(':').collect();
    match parts.len() {
        3 => {
            let h: f64 = parts[0].parse().unwrap_or(0.0);
            let m: f64 = parts[1].parse().unwrap_or(0.0);
            let s: f64 = parts[2].parse().unwrap_or(0.0);
            ((h * 3600.0 + m * 60.0 + s) * fps).round() as i64
        }
        4 => {
            let h: f64 = parts[0].parse().unwrap_or(0.0);
            let m: f64 = parts[1].parse().unwrap_or(0.0);
            let s: f64 = parts[2].parse().unwrap_or(0.0);
            let f: i64 = parts[3].parse().unwrap_or(0);
            ((h * 3600.0 + m * 60.0 + s) * fps).round() as i64 + f
        }
        _ => 0,
    }
}

fn strip_timewarp_prefix(resource: &str) -> &str {
    if let Some(rest) = resource.strip_prefix("timewarp:") {
        if let Some((_speed, path)) = rest.split_once(':') {
            return path;
        }
    }
    resource
}

fn find_active_sequence_tractor<'a>(
    tractor_list: &[Node<'a, 'a>],
    tractors: &HashMap<String, Node<'a, 'a>>,
) -> Option<Node<'a, 'a>> {
    for &tr in tractor_list {
        let props = collect_props(tr);
        if props
            .get("kdenlive:projectTractor")
            .map(|s| s == "1")
            .unwrap_or(false)
        {
            if let Some(first_track) = tr.children().find(|n| n.has_tag_name("track")) {
                if let Some(seq_id) = first_track.attribute("producer") {
                    if let Some(&seq) = tractors.get(seq_id) {
                        return Some(seq);
                    }
                }
            }
        }
    }

    if let Some(&main_tr) = tractors.get("maintractor") {
        return Some(main_tr);
    }

    for &tr in tractor_list.iter().rev() {
        let props = collect_props(tr);
        if props.contains_key("kdenlive:uuid") {
            return Some(tr);
        }
    }

    tractor_list.last().copied()
}

fn extract_playlist_items(
    playlist: Node,
    producers: &HashMap<String, ProducerInfo>,
    mlt_root: &Path,
    fps: f64,
    vault_index: &mut VaultIndex,
    vault_dirty: &mut bool,
) -> Vec<RawItem> {
    let mut items = Vec::new();
    let mut cursor_frame = 0_i64;

    for child in playlist.children().filter(|n| n.is_element()) {
        match child.tag_name().name() {
            "blank" => {
                cursor_frame += parse_time_to_frames(child.attribute("length"), fps);
            }
            "entry" => {
                let prod_id = child.attribute("producer").unwrap_or("");
                let prod_info = producers.get(prod_id);
                let props = prod_info.map(|p| &p.props);

                let in_attr = child
                    .attribute("in")
                    .or_else(|| prod_info.and_then(|p| p.in_attr.as_deref()));
                let out_attr = child
                    .attribute("out")
                    .or_else(|| prod_info.and_then(|p| p.out_attr.as_deref()))
                    .or_else(|| props.and_then(|p| p.get("length").map(String::as_str)));

                let in_frame = parse_time_to_frames(in_attr, fps);
                let out_frame = parse_time_to_frames(out_attr, fps);
                let duration = if out_frame >= in_frame {
                    (out_frame - in_frame + 1).max(1)
                } else {
                    0
                };

                let raw_resource = props
                    .and_then(|p| p.get("resource"))
                    .cloned()
                    .unwrap_or_default();
                let clean_resource = strip_timewarp_prefix(&raw_resource);
                let resource_path = if !clean_resource.is_empty() {
                    let p = Path::new(clean_resource);
                    if p.is_absolute() {
                        p.to_path_buf()
                    } else {
                        mlt_root.join(p)
                    }
                } else {
                    PathBuf::new()
                };

                let clip_name = props
                    .and_then(|p| p.get("kdenlive:clipname"))
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .or_else(|| {
                        resource_path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .map(String::from)
                    })
                    .unwrap_or_else(|| prod_id.to_string());

                let source_hash = if !clean_resource.is_empty() {
                    if resource_path.exists() {
                        match VaultManager::get_or_ingest_cached(vault_index, &resource_path) {
                            Ok((asset, changed)) => {
                                if changed {
                                    *vault_dirty = true;
                                }
                                asset.hash
                            }
                            Err(_) => format!(
                                "blake3:{}",
                                blake3::hash(resource_path.to_string_lossy().as_bytes()).to_hex()
                            ),
                        }
                    } else {
                        format!(
                            "blake3:{}",
                            blake3::hash(resource_path.to_string_lossy().as_bytes()).to_hex()
                        )
                    }
                } else {
                    format!("blake3:virtual:{}", prod_id)
                };

                items.push(RawItem {
                    name: clip_name,
                    source_hash,
                    in_frame,
                    out_frame,
                    record_frame: cursor_frame,
                    duration_frames: duration,
                });

                cursor_frame += duration;
            }
            _ => {}
        }
    }

    items
}

fn reconcile_track_items(
    parent_items: &[ClipItem],
    all_parent_items: &[&ClipItem],
    assigned: &mut HashSet<String>,
    raw_items: Vec<RawItem>,
) -> Vec<ClipItem> {
    let mut matched_ids: Vec<Option<String>> = vec![None; raw_items.len()];

    // Pass 1: Exact match on same track (source_hash, in_frame, out_frame)
    for (idx, raw) in raw_items.iter().enumerate() {
        if let Some(p) = parent_items.iter().find(|p| {
            !assigned.contains(&p.id)
                && p.source_hash == raw.source_hash
                && p.in_frame == raw.in_frame
                && p.out_frame == raw.out_frame
        }) {
            assigned.insert(p.id.clone());
            matched_ids[idx] = Some(p.id.clone());
        }
    }

    // Pass 2: One-sided trim match on same track (source_hash, either in_frame or out_frame matches)
    for (idx, raw) in raw_items.iter().enumerate() {
        if matched_ids[idx].is_some() {
            continue;
        }
        if let Some(p) = parent_items.iter().find(|p| {
            !assigned.contains(&p.id)
                && p.source_hash == raw.source_hash
                && (p.in_frame == raw.in_frame || p.out_frame == raw.out_frame)
        }) {
            assigned.insert(p.id.clone());
            matched_ids[idx] = Some(p.id.clone());
        }
    }

    // Pass 3: Cross-track exact match (preserves UUID when a clip moves between tracks)
    for (idx, raw) in raw_items.iter().enumerate() {
        if matched_ids[idx].is_some() {
            continue;
        }
        if let Some(p) = all_parent_items.iter().find(|p| {
            !assigned.contains(&p.id)
                && p.source_hash == raw.source_hash
                && p.in_frame == raw.in_frame
                && p.out_frame == raw.out_frame
        }) {
            assigned.insert(p.id.clone());
            matched_ids[idx] = Some(p.id.clone());
        }
    }

    // Pass 4: Unmatched same source_hash on same track by order
    for (idx, raw) in raw_items.iter().enumerate() {
        if matched_ids[idx].is_some() {
            continue;
        }
        if let Some(p) = parent_items
            .iter()
            .find(|p| !assigned.contains(&p.id) && p.source_hash == raw.source_hash)
        {
            assigned.insert(p.id.clone());
            matched_ids[idx] = Some(p.id.clone());
        }
    }

    // Pass 4: Build ClipItems (minting fresh UUIDs for new items)
    let mut result = Vec::with_capacity(raw_items.len());
    let mut prev_id: Option<String> = None;

    for (idx, raw) in raw_items.into_iter().enumerate() {
        let vit_id = matched_ids[idx]
            .take()
            .unwrap_or_else(|| Uuid::new_v4().to_string());

        let item = ClipItem {
            id: vit_id.clone(),
            source_hash: raw.source_hash,
            name: raw.name,
            in_frame: raw.in_frame,
            out_frame: raw.out_frame,
            record_frame: raw.record_frame,
            duration_frames: raw.duration_frames,
            after: prev_id,
            split_from: None,
        };
        prev_id = Some(vit_id);
        result.push(item);
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_kdenlive_xml_native() {
        let xml = r#"<?xml version='1.0' encoding='utf-8'?>
<mlt LC_NUMERIC="C" version="7.24.0" root="/tmp/footage" title="Demo">
  <profile frame_rate_num="24" frame_rate_den="1"/>
  <chain id="chain0">
    <property name="resource">interview.mp4</property>
    <property name="kdenlive:id">4</property>
    <property name="kdenlive:clipname">Interview A</property>
  </chain>
  <playlist id="playlist_v1">
    <entry producer="chain0" in="0" out="95"/>
    <blank length="24"/>
    <entry producer="chain0" in="10" out="59"/>
  </playlist>
  <tractor id="seq_main">
    <property name="kdenlive:sequenceproperties.name">Main Sequence</property>
    <track producer="black_track"/>
    <track producer="playlist_v1"/>
  </tractor>
  <tractor id="project_tractor">
    <property name="kdenlive:projectTractor">1</property>
    <track producer="seq_main"/>
  </tractor>
</mlt>"#;

        let dir = std::env::temp_dir().join(format!("v_git_kdenlive_rust_{}", Uuid::new_v4()));
        let vit_dir = dir.join(".v-git");
        fs::create_dir_all(&vit_dir).unwrap();
        let proj = dir.join("demo.kdenlive");
        fs::write(&proj, xml).unwrap();

        let snap = KdenliveAdapter::parse_to_snapshot(&vit_dir, &proj, None).unwrap();
        assert_eq!(snap.timeline_name, "Main Sequence");
        assert_eq!(snap.frame_rate, 24.0);
        let v1 = &snap.tracks["V1"];
        assert_eq!(v1.items.len(), 2);
        assert_eq!(v1.items[0].duration_frames, 96);
        assert_eq!(v1.items[1].record_frame, 120);
        assert_eq!(v1.items[1].after, Some(v1.items[0].id.clone()));

        let _ = fs::remove_dir_all(&dir);
    }
}
