use anyhow::{Context, Result};
use serde::Deserialize;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::Command;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

use crate::kdenlive::KdenliveAdapter;
use crate::merge::ThreeWayMerger;
use crate::model::DerivedOperation;
use crate::repo::{validate_ref_name, HeadState, Repository};
use crate::vault::VaultManager;

const INDEX_HTML: &str = include_str!("ui/index.html");
const MAX_BODY_BYTES: usize = 1024 * 1024; // 1 MB

#[derive(Deserialize)]
struct CommitReq {
    message: String,
}

#[derive(Deserialize)]
struct BranchReq {
    name: String,
}

#[derive(Deserialize)]
struct CheckoutReq {
    target: String,
    #[serde(default)]
    no_reload: bool,
    #[serde(default)]
    force: bool,
}

#[derive(Deserialize)]
struct MergeReq {
    branch: String,
}

pub fn run_server(repo_root: &Path, port: u16, open_browser: bool) -> Result<()> {
    let addr = format!("127.0.0.1:{}", port);
    let server = Server::http(&addr)
        .map_err(|e| anyhow::anyhow!("Failed to bind v-git web UI at {}: {}", addr, e))?;

    let bound_port = server
        .server_addr()
        .to_ip()
        .map(|a| a.port())
        .unwrap_or(port);
    let url = format!("http://127.0.0.1:{}", bound_port);
    println!("v-git Web UI running at {}", url);
    println!("Press Ctrl+C to stop.");

    if open_browser {
        if cfg!(target_os = "macos") {
            let _ = Command::new("open").arg(&url).spawn();
        } else if cfg!(target_os = "linux") {
            let _ = Command::new("xdg-open").arg(&url).spawn();
        } else if cfg!(target_os = "windows") {
            let _ = Command::new("cmd").args(["/c", "start", &url]).spawn();
        }
    }

    let root_arc = Arc::new(repo_root.to_path_buf());
    let repo_mutex = Arc::new(Mutex::new(()));
    let (tx, rx) = mpsc::channel::<Request>();
    let rx_arc = Arc::new(Mutex::new(rx));

    for _ in 0..4 {
        let root_clone = Arc::clone(&root_arc);
        let mutex_clone = Arc::clone(&repo_mutex);
        let rx_clone = Arc::clone(&rx_arc);
        thread::spawn(move || loop {
            let req = {
                let Ok(guard) = rx_clone.lock() else {
                    break;
                };
                guard.recv()
            };
            let Ok(mut req) = req else {
                break;
            };
            let response = handle_request(&root_clone, &mutex_clone, &mut req, bound_port);
            let _ = req.respond(response);
        });
    }

    for req in server.incoming_requests() {
        let _ = tx.send(req);
    }

    Ok(())
}

fn json_response(status: u16, body: serde_json::Value) -> Response<std::io::Cursor<Vec<u8>>> {
    let bytes = serde_json::to_vec(&body).unwrap_or_else(|_| b"{}".to_vec());
    let header = Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).unwrap();
    Response::from_data(bytes)
        .with_status_code(StatusCode(status))
        .with_header(header)
}

fn html_response(html: &str) -> Response<std::io::Cursor<Vec<u8>>> {
    let header =
        Header::from_bytes(&b"Content-Type"[..], &b"text/html; charset=utf-8"[..]).unwrap();
    Response::from_string(html).with_header(header)
}

fn is_local_origin_or_host(req: &Request, port: u16) -> bool {
    let expected_hosts = [
        format!("127.0.0.1:{}", port),
        format!("localhost:{}", port),
        "127.0.0.1".to_string(),
        "localhost".to_string(),
    ];

    for h in req.headers() {
        if h.field.equiv("Host") {
            let val = h.value.as_str().trim();
            if !expected_hosts.iter().any(|eh| eh.eq_ignore_ascii_case(val)) {
                return false;
            }
        }
        if h.field.equiv("Origin") {
            let val = h.value.as_str().trim();
            let valid = val.eq_ignore_ascii_case(&format!("http://127.0.0.1:{}", port))
                || val.eq_ignore_ascii_case(&format!("http://localhost:{}", port));
            if !valid {
                return false;
            }
        }
    }
    true
}

fn has_json_content_type(req: &Request) -> bool {
    req.headers().iter().any(|h| {
        h.field.equiv("Content-Type")
            && h.value
                .as_str()
                .to_ascii_lowercase()
                .starts_with("application/json")
    })
}

enum BodyError {
    TooLarge,
    Invalid(anyhow::Error),
}

fn read_body<T: serde::de::DeserializeOwned>(
    req: &mut Request,
) -> std::result::Result<T, BodyError> {
    let mut limited = req.as_reader().take((MAX_BODY_BYTES + 1) as u64);
    let mut buf = Vec::new();
    limited
        .read_to_end(&mut buf)
        .map_err(|e| BodyError::Invalid(e.into()))?;
    if buf.len() > MAX_BODY_BYTES {
        return Err(BodyError::TooLarge);
    }
    serde_json::from_slice(&buf)
        .map_err(|e| BodyError::Invalid(anyhow::anyhow!("Invalid JSON body: {}", e)))
}

fn handle_request(
    repo_root: &Path,
    repo_mutex: &Mutex<()>,
    req: &mut Request,
    port: u16,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let url = req.url().split('?').next().unwrap_or("/").to_string();
    let method = req.method().clone();

    if !is_local_origin_or_host(req, port) {
        return json_response(403, serde_json::json!({ "error": "Forbidden host/origin" }));
    }

    if method == Method::Get && url == "/" {
        return html_response(INDEX_HTML);
    }

    if method == Method::Post && !has_json_content_type(req) {
        return json_response(
            415,
            serde_json::json!({ "error": "Content-Type must be application/json" }),
        );
    }

    let _guard = match repo_mutex.lock() {
        Ok(g) => g,
        Err(_) => {
            return json_response(500, serde_json::json!({ "error": "Server lock poisoned" }))
        }
    };

    let r = match Repository::find(repo_root) {
        Ok(repo) => repo,
        Err(e) => return json_response(500, serde_json::json!({ "error": e.to_string() })),
    };

    let result: std::result::Result<serde_json::Value, (u16, String)> =
        (|| match (method, url.as_str()) {
            (Method::Get, "/api/status") => {
                let (head, detached) = match r.get_head_state().map_err(|e| (500, e.to_string()))? {
                    HeadState::Branch(b) => (b, false),
                    HeadState::Detached(cid) => (cid, true),
                };
                let branches = r.get_branches().map_err(|e| (500, e.to_string()))?;
                let cfg = r.load_config().map_err(|e| (500, e.to_string()))?;
                let dirty = cfg
                    .project_file
                    .as_deref()
                    .and_then(|pf| r.resolve_project_path(pf).ok())
                    .and_then(|pp| r.is_working_tree_dirty(&pp).ok())
                    .unwrap_or(false);
                let repo_name = r
                    .root
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("v-git Project")
                    .to_string();
                Ok(serde_json::json!({
                    "head": head,
                    "detached": detached,
                    "dirty": dirty,
                    "branches": branches,
                    "adapter": cfg.adapter,
                    "project_file": cfg.project_file,
                    "repo_name": repo_name,
                }))
            }
            (Method::Get, "/api/log") => {
                let commits = r.get_log().map_err(|e| (500, e.to_string()))?;
                let mut entries = Vec::new();
                for meta in commits {
                    let ops_path = r.vit_dir.join("versions").join(&meta.id).join("ops.json");
                    let ops: Vec<DerivedOperation> = if ops_path.exists() {
                        fs::read_to_string(&ops_path)
                            .ok()
                            .and_then(|s| serde_json::from_str(&s).ok())
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    entries.push(serde_json::json!({ "meta": meta, "ops": ops }));
                }
                Ok(serde_json::json!({ "commits": entries }))
            }
            (Method::Get, path) if path.starts_with("/api/snapshot/") => {
                let cid = path.trim_start_matches("/api/snapshot/");
                validate_ref_name(cid).map_err(|e| (400, e.to_string()))?;
                let snap = r.load_snapshot(cid).map_err(|e| (404, e.to_string()))?;
                serde_json::to_value(snap).map_err(|e| (500, e.to_string()))
            }
            (Method::Get, "/api/vault") => {
                let vault = VaultManager::new(&r.root);
                let idx = vault.load_index().map_err(|e| (500, e.to_string()))?;
                serde_json::to_value(idx).map_err(|e| (500, e.to_string()))
            }
            (Method::Post, "/api/vault/verify") => {
                let vault = VaultManager::new(&r.root);
                let broken = vault
                    .verify_integrity(false)
                    .map_err(|e| (500, e.to_string()))?;
                Ok(serde_json::json!({ "broken": broken }))
            }
            (Method::Post, "/api/commit") => {
                let body: CommitReq = parse_body(req)?;
                let message = body.message.trim();
                if message.is_empty() {
                    return Err((400, "Commit message cannot be empty".to_string()));
                }
                let _lock = r.acquire_lock().map_err(|e| (500, e.to_string()))?;
                let mut cfg = r.load_config().map_err(|e| (500, e.to_string()))?;
                if cfg.project_file.is_none() {
                    if let Some(det) = Repository::detect_kdenlive_project(&r.root) {
                        cfg.adapter = Some("kdenlive".to_string());
                        cfg.project_file = Some(det);
                        let _ = r.save_config(&cfg);
                    }
                }
                if let Some(ref adp) = cfg.adapter {
                    if adp != "kdenlive" {
                        return Err((400, format!("Unsupported adapter '{}'", adp)));
                    }
                }
                let pf = cfg
                    .project_file
                    .context("No Kdenlive project file configured for this repository.")
                    .map_err(|e| (400, e.to_string()))?;
                let project_path = r
                    .resolve_project_path(&pf)
                    .map_err(|e| (400, e.to_string()))?;
                let head_cid = r.resolve_head_commit().ok().flatten();
                let parent_snapshot = head_cid
                    .as_deref()
                    .and_then(|cid| r.load_snapshot(cid).ok());
                let snapshot = KdenliveAdapter::parse_to_snapshot(
                    &r.vit_dir,
                    &project_path,
                    parent_snapshot.as_ref(),
                )
                .map_err(|e| (400, e.to_string()))?;
                let parent_ids: Vec<String> = head_cid.into_iter().collect();
                let commit_id = r
                    .commit_with_parents_locked(message, snapshot, parent_ids, Some(&project_path))
                    .map_err(|e| (400, e.to_string()))?;
                Ok(serde_json::json!({ "commit_id": commit_id }))
            }
            (Method::Post, "/api/branch") => {
                let body: BranchReq = parse_body(req)?;
                r.create_branch(&body.name)
                    .map_err(|e| (400, e.to_string()))?;
                Ok(serde_json::json!({ "created": body.name }))
            }
            (Method::Post, "/api/checkout") => {
                let body: CheckoutReq = parse_body(req)?;
                let _lock = r.acquire_lock().map_err(|e| (500, e.to_string()))?;
                let (new_head, target_cid) = r
                    .resolve_checkout_target(&body.target)
                    .map_err(|e| (404, e.to_string()))?;

                let cfg = r.load_config().map_err(|e| (500, e.to_string()))?;
                if let Some(ref adp) = cfg.adapter {
                    if adp != "kdenlive" {
                        return Err((400, format!("Unsupported adapter '{}'", adp)));
                    }
                }
                if let Some(pf) = cfg.project_file {
                    let project_path = r
                        .resolve_project_path(&pf)
                        .map_err(|e| (400, e.to_string()))?;
                    if !body.force
                        && r.is_working_tree_dirty(&project_path)
                            .map_err(|e| (500, e.to_string()))?
                    {
                        return Err((
                            409,
                            format!(
                                "Uncommitted changes in '{}'. Commit first or force checkout.",
                                pf
                            ),
                        ));
                    }
                    if let Some(target_sidecar) = r
                        .get_commit_sidecar_path(&target_cid)
                        .map_err(|e| (500, e.to_string()))?
                    {
                        KdenliveAdapter::restore_sidecar(
                            &target_sidecar,
                            &project_path,
                            body.no_reload,
                        )
                        .map_err(|e| (500, e.to_string()))?;
                    }
                }

                r.apply_head_and_sidecar(&new_head, &target_cid)
                    .map_err(|e| (500, e.to_string()))?;
                Ok(serde_json::json!({ "checked_out": body.target }))
            }
            (Method::Post, "/api/merge") => {
                let body: MergeReq = parse_body(req)?;
                validate_ref_name(&body.branch).map_err(|e| (400, e.to_string()))?;
                let _lock = r.acquire_lock().map_err(|e| (500, e.to_string()))?;

                let head_branch = match r.get_head_state().map_err(|e| (500, e.to_string()))? {
                    HeadState::Branch(b) => b,
                    HeadState::Detached(_) => {
                        return Err((400, "Cannot merge into detached HEAD".to_string()))
                    }
                };
                if body.branch == head_branch {
                    return Err((
                        400,
                        format!("Cannot merge branch '{}' into itself.", body.branch),
                    ));
                }
                let cfg = r.load_config().map_err(|e| (500, e.to_string()))?;
                if let Some(ref pf) = cfg.project_file {
                    let pp = r
                        .resolve_project_path(pf)
                        .map_err(|e| (400, e.to_string()))?;
                    if r.is_working_tree_dirty(&pp)
                        .map_err(|e| (500, e.to_string()))?
                    {
                        return Err((
                            409,
                            format!(
                                "Uncommitted changes in '{}'. Commit or discard before merging.",
                                pf
                            ),
                        ));
                    }
                }
                let head_cid = r
                    .get_latest_commit_id(&head_branch)
                    .map_err(|e| (500, e.to_string()))?
                    .context("Current branch has no commits")
                    .map_err(|e| (400, e.to_string()))?;
                let target_cid = r
                    .get_latest_commit_id(&body.branch)
                    .map_err(|e| (500, e.to_string()))?
                    .context(format!("Branch '{}' has no commits", body.branch))
                    .map_err(|e| (404, e.to_string()))?;

                let snap_a = r
                    .load_snapshot(&head_cid)
                    .map_err(|e| (500, e.to_string()))?;
                let snap_b = r
                    .load_snapshot(&target_cid)
                    .map_err(|e| (500, e.to_string()))?;
                let ancestor_cid = r
                    .find_common_ancestor(&head_cid, &target_cid)
                    .map_err(|e| (400, e.to_string()))?;
                let base = r
                    .load_snapshot(&ancestor_cid)
                    .map_err(|e| (500, e.to_string()))?;
                let ours_sidecar = r
                    .get_commit_sidecar_path(&head_cid)
                    .map_err(|e| (500, e.to_string()))?;

                match ThreeWayMerger::merge(&base, &snap_a, &snap_b) {
                    Ok(merged) => {
                        let msg = format!("Merge branch '{}' into {}", body.branch, head_branch);
                        let cid = r
                            .commit_with_parents_locked(
                                &msg,
                                merged,
                                vec![head_cid, target_cid],
                                ours_sidecar.as_deref(),
                            )
                            .map_err(|e| (500, e.to_string()))?;
                        if let (Some(sc), Some(pf)) = (ours_sidecar, cfg.project_file) {
                            let pp = r
                                .resolve_project_path(&pf)
                                .map_err(|e| (400, e.to_string()))?;
                            KdenliveAdapter::restore_sidecar(&sc, &pp, true)
                                .map_err(|e| (500, e.to_string()))?;
                        }
                        Ok(serde_json::json!({ "commit_id": cid }))
                    }
                    Err(conflicts) => {
                        let msg = conflicts
                            .iter()
                            .map(|c| format!("{}: {}", c.clip_id, c.description))
                            .collect::<Vec<_>>()
                            .join("; ");
                        Err((409, format!("Merge conflict(s): {}", msg)))
                    }
                }
            }
            _ => Err((404, "Not found".to_string())),
        })();

    match result {
        Ok(val) => json_response(200, val),
        Err((status, msg)) => json_response(status, serde_json::json!({ "error": msg })),
    }
}

fn parse_body<T: serde::de::DeserializeOwned>(
    req: &mut Request,
) -> std::result::Result<T, (u16, String)> {
    read_body(req).map_err(|e| match e {
        BodyError::TooLarge => (413, "Payload Too Large (max 1 MB)".to_string()),
        BodyError::Invalid(err) => (400, err.to_string()),
    })
}
