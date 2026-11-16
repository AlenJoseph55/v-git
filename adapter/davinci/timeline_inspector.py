"""
Inspector module that reads the current DaVinci Resolve timeline structure
and converts it into the canonical VIT snapshot JSON format.
"""

from typing import Dict, Any, Optional, Callable
from .id_mapper import IdMapper


class TimelineInspector:
    def __init__(self, bridge, id_mapper: IdMapper, hash_resolver: Optional[Callable[[str], str]] = None):
        """
        hash_resolver: a function (file_path: str) -> str that returns the BLAKE3 hash of media in the vault.
        """
        self.bridge = bridge
        self.id_mapper = id_mapper
        self.hash_resolver = hash_resolver or (lambda p: f"hash:{p}")

    def inspect_current_timeline(self) -> Dict[str, Any]:
        timeline = self.bridge.get_current_timeline()
        timeline_name = timeline.GetName()
        start_tc = timeline.GetStartTimecode() or "01:00:00:00"

        # Frame rate
        try:
            fps = float(timeline.GetSetting("timelineFrameRate") or 24.0)
        except Exception:
            fps = 24.0

        tracks_data: Dict[str, Any] = {}

        for track_type in ["video", "audio"]:
            count = timeline.GetTrackCount(track_type)
            prefix = "V" if track_type == "video" else "A"

            for track_idx in range(1, count + 1):
                track_id = f"{prefix}{track_idx}"
                raw_items = []
                items = timeline.GetItemListInTrack(track_type, track_idx) or []

                for item in items:
                    name = item.GetName() or "Unnamed Clip"
                    res_uid = None
                    try:
                        res_uid = item.GetUniqueId()
                    except Exception:
                        pass

                    # Extract timecodes / frames
                    start_frame = int(item.GetStart() or 0)
                    end_frame = int(item.GetEnd() or 0)
                    duration = int(item.GetDuration() or (end_frame - start_frame))

                    # In / out source offsets
                    # In Resolve API, GetLeftOffset gives the source start frame
                    try:
                        in_frame = int(item.GetLeftOffset() or 0)
                    except Exception:
                        in_frame = 0
                    out_frame = in_frame + duration

                    # Resolve source media file path
                    file_path = ""
                    try:
                        mpi = item.GetMediaPoolItem()
                        if mpi:
                            props = mpi.GetClipProperty()
                            file_path = props.get("File Path", "")
                    except Exception:
                        pass

                    source_hash = self.hash_resolver(file_path) if file_path else "blake3:placeholder"

                    raw_items.append({
                        "name": name,
                        "source_hash": source_hash,
                        "in_frame": in_frame,
                        "out_frame": out_frame,
                        "record_frame": start_frame,
                        "duration_frames": duration,
                        "resolve_unique_id": res_uid
                    })

                # Reconcile permanent VIT UUIDs and neighbor 'after' pointers
                enriched_items = self.id_mapper.reconcile_track_items(track_id, raw_items)

                tracks_data[track_id] = {
                    "track_type": track_type,
                    "index": track_idx,
                    "items": enriched_items
                }

        return {
            "version": 1,
            "timeline_name": timeline_name,
            "frame_rate": fps,
            "start_timecode": start_tc,
            "tracks": tracks_data
        }
