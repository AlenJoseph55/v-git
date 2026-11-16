"""
VIT UUID identity mapper for DaVinci Resolve timeline items.
Maps ephemeral Resolve TimelineItem instances to stable VIT UUIDs using heuristic signatures.
"""

import json
import os
import uuid
from typing import Dict, List, Optional, Tuple, Any


class ClipSignature:
    @staticmethod
    def compute(source_hash: str, in_frame: int, out_frame: int, track: str) -> str:
        return f"{source_hash}::{track}::{in_frame}::{out_frame}"


class IdMapper:
    def __init__(self, map_path: str):
        self.map_path = map_path
        # Map: vit_uuid -> { "source_hash": str, "in_frame": int, "out_frame": int, "track": str, "last_resolve_id": str }
        self.registry: Dict[str, Dict[str, Any]] = {}
        self.load()

    def load(self) -> None:
        if os.path.exists(self.map_path):
            try:
                with open(self.map_path, "r", encoding="utf-8") as f:
                    self.registry = json.load(f)
            except Exception:
                self.registry = {}

    def save(self) -> None:
        os.makedirs(os.path.dirname(self.map_path), exist_ok=True)
        with open(self.map_path, "w", encoding="utf-8") as f:
            json.dump(self.registry, f, indent=2)

    def reconcile_track_items(
        self,
        track_name: str,
        raw_items: List[Dict[str, Any]]
    ) -> List[Dict[str, Any]]:
        """
        Takes raw inspected timeline items for a track (in timeline order) and returns
        items enriched with permanent VIT UUIDs and neighbor 'after' pointers.
        
        raw_item schema:
          - source_hash: str
          - in_frame: int
          - out_frame: int
          - record_frame: int
          - duration_frames: int
          - name: str
          - resolve_unique_id: Optional[str]
        """
        # Build quick lookup of existing known UUIDs by signature
        sig_to_uuid: Dict[str, List[str]] = {}
        for vit_id, data in self.registry.items():
            sig = ClipSignature.compute(
                data["source_hash"], data["in_frame"], data["out_frame"], data.get("track", track_name)
            )
            sig_to_uuid.setdefault(sig, []).append(vit_id)

        # Also lookup by last_resolve_id if available
        resolve_id_to_uuid: Dict[str, str] = {}
        for vit_id, data in self.registry.items():
            res_id = data.get("last_resolve_id")
            if res_id:
                resolve_id_to_uuid[res_id] = vit_id

        enriched_items: List[Dict[str, Any]] = []
        assigned_uuids_in_pass = set()

        # Pass 1: Try exact Resolve ID match first if valid
        for item in raw_items:
            assigned_id = None
            res_id = item.get("resolve_unique_id")
            if res_id and res_id in resolve_id_to_uuid:
                candidate = resolve_id_to_uuid[res_id]
                if candidate not in assigned_uuids_in_pass:
                    assigned_id = candidate

            # Pass 2: Match by exact content signature (source + in + out + track)
            if not assigned_id:
                sig = ClipSignature.compute(
                    item["source_hash"], item["in_frame"], item["out_frame"], track_name
                )
                candidates = sig_to_uuid.get(sig, [])
                for cand in candidates:
                    if cand not in assigned_uuids_in_pass:
                        assigned_id = cand
                        break

            # Pass 3: Fresh UUID if new clip
            if not assigned_id:
                assigned_id = str(uuid.uuid4())

            assigned_uuids_in_pass.add(assigned_id)

            # Update registry
            self.registry[assigned_id] = {
                "source_hash": item["source_hash"],
                "in_frame": item["in_frame"],
                "out_frame": item["out_frame"],
                "track": track_name,
                "name": item.get("name", ""),
                "last_resolve_id": res_id or ""
            }

            enriched_item = dict(item)
            enriched_item["id"] = assigned_id
            enriched_items.append(enriched_item)

        # Set neighbor-anchored 'after' pointers based on sequence order
        prev_id = None
        for item in enriched_items:
            item["after"] = prev_id
            prev_id = item["id"]

        self.save()
        return enriched_items
