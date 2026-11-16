"""
CLI runner for DaVinci Resolve adapter.
Provides convenient high-level commands for editors to interact with VIT directly
from their terminal or Resolve script shortcuts.
"""

import argparse
import json
import os
import subprocess
import sys
from typing import Optional

from .resolve_bridge import ResolveBridge
from .id_mapper import IdMapper
from .timeline_inspector import TimelineInspector
from .drt_manager import DrtManager


def resolve_media_hash(vit_bin: str, repo_root: str, file_path: str) -> str:
    """
    Calls 'vit hash-file <path>' or computes BLAKE3 hash via VIT CLI.
    If vit binary is not built yet, falls back to a placeholder hash for bootstrapping.
    """
    if os.path.exists(vit_bin):
        try:
            res = subprocess.run(
                [vit_bin, "vault", "hash", file_path],
                capture_output=True,
                text=True,
                cwd=repo_root
            )
            if res.returncode == 0:
                return res.stdout.strip()
        except Exception:
            pass

    import hashlib
    # Fallback SHA256/size hash until rust binary is invoked
    return f"blake3:{hashlib.sha256(file_path.encode()).hexdigest()[:16]}"


def main():
    parser = argparse.ArgumentParser(description="VIT DaVinci Resolve Studio Adapter")
    subparsers = parser.add_subparsers(dest="command", required=True)

    # commit command
    commit_p = subparsers.add_parser("commit", help="Commit current DaVinci timeline to VIT")
    commit_p.add_argument("-m", "--message", required=True, help="Commit message")
    commit_p.add_argument("--repo", default=".", help="Path to VIT repository root")

    # checkout command
    co_p = subparsers.add_parser("checkout", help="Checkout a VIT branch into DaVinci Resolve")
    co_p.add_argument("branch", help="Branch or version to checkout")
    co_p.add_argument("--repo", default=".", help="Path to VIT repository root")

    args = parser.parse_args()
    repo_root = os.path.abspath(args.repo)
    vit_dir = os.path.join(repo_root, ".vit")
    adapter_dir = os.path.join(vit_dir, "adapter")
    os.makedirs(adapter_dir, exist_ok=True)

    id_map_path = os.path.join(adapter_dir, "resolve_id_map.json")
    id_mapper = IdMapper(id_map_path)

    bridge = ResolveBridge()
    if not bridge.connect():
        print("Error: Could not connect to DaVinci Resolve Studio.", file=sys.stderr)
        print("Please ensure DaVinci Resolve Studio is running and external scripting is enabled in Preferences.", file=sys.stderr)
        sys.exit(1)

    vit_bin = os.path.join(repo_root, "target", "debug", "vit")

    if args.command == "commit":
        inspector = TimelineInspector(
            bridge=bridge,
            id_mapper=id_mapper,
            hash_resolver=lambda p: resolve_media_hash(vit_bin, repo_root, p)
        )
        drt_mgr = DrtManager(bridge=bridge)

        print("[1/3] Inspecting active timeline...")
        snapshot = inspector.inspect_current_timeline()

        # Temporary paths for sidecar export
        tmp_snapshot = os.path.join(adapter_dir, "staged_snapshot.json")
        tmp_drt = os.path.join(adapter_dir, "staged_sidecar.drt")

        with open(tmp_snapshot, "w", encoding="utf-8") as f:
            json.dump(snapshot, f, indent=2)

        print("[2/3] Exporting DRT sidecar...")
        if not drt_mgr.export_active_timeline(tmp_drt):
            print("Error: Failed to export DRT from DaVinci Resolve.", file=sys.stderr)
            sys.exit(1)

        print("[3/3] Calling VIT core commit...")
        vit_cmd = [
            vit_bin if os.path.exists(vit_bin) else "vit",
            "commit",
            "-m", args.message,
            "--snapshot", tmp_snapshot,
            "--sidecar", tmp_drt
        ]
        res = subprocess.run(vit_cmd, cwd=repo_root)
        if res.returncode != 0:
            print(f"VIT commit failed with exit code {res.returncode}", file=sys.stderr)
            sys.exit(res.returncode)

        print(f"Successfully committed version: '{args.message}'")

    elif args.command == "checkout":
        print(f"Checking out branch '{args.branch}' via VIT...")
        vit_cmd = [
            vit_bin if os.path.exists(vit_bin) else "vit",
            "checkout", args.branch
        ]
        res = subprocess.run(vit_cmd, capture_output=True, text=True, cwd=repo_root)
        if res.returncode != 0:
            print(f"VIT checkout failed: {res.stderr}", file=sys.stderr)
            sys.exit(res.returncode)

        # Retrieve sidecar path for checked out version
        sidecar_path = os.path.join(vit_dir, "current_sidecar.drt")
        if not os.path.exists(sidecar_path):
            print(f"Warning: No sidecar DRT found at {sidecar_path}", file=sys.stderr)
            sys.exit(1)

        drt_mgr = DrtManager(bridge=bridge)
        print("Restoring timeline in DaVinci Resolve...")
        drt_mgr.import_and_switch(sidecar_path, branch_name=args.branch)
        print(f"Switched DaVinci Resolve to branch '{args.branch}'")


if __name__ == "__main__":
    main()
