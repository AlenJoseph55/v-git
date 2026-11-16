"""
Mock DaVinci Resolve Studio environment for unit and integration testing.
Emulates the exact methods and behaviors of DaVinci Resolve's Python scripting API.
"""

import os
import json
import uuid
from typing import Dict, List, Optional, Any


class MockMediaPoolItem:
    def __init__(self, name: str, file_path: str):
        self._name = name
        self._file_path = file_path
        self._unique_id = f"mpi-{uuid.uuid4().hex[:8]}"

    def GetClipProperty(self, prop_name: Optional[str] = None) -> Any:
        props = {
            "Clip Name": self._name,
            "File Path": self._file_path,
            "FPS": 24.0,
            "Type": "Video + Audio"
        }
        if prop_name:
            return props.get(prop_name, "")
        return props

    def GetUniqueId(self) -> str:
        return self._unique_id


class MockTimelineItem:
    def __init__(
        self,
        name: str,
        media_pool_item: MockMediaPoolItem,
        start_frame: int,
        end_frame: int,
        in_offset: int = 0
    ):
        self._name = name
        self._media_pool_item = media_pool_item
        self._start = start_frame
        self._end = end_frame
        self._in_offset = in_offset
        self._unique_id = f"item-{uuid.uuid4().hex[:8]}"

    def GetName(self) -> str:
        return self._name

    def GetStart(self) -> int:
        return self._start

    def GetEnd(self) -> int:
        return self._end

    def GetDuration(self) -> int:
        return self._end - self._start

    def GetLeftOffset(self) -> int:
        return self._in_offset

    def GetUniqueId(self) -> str:
        return self._unique_id

    def GetMediaPoolItem(self) -> MockMediaPoolItem:
        return self._media_pool_item


class MockTimeline:
    def __init__(self, name: str, fps: float = 24.0):
        self._name = name
        self._fps = fps
        self._tracks: Dict[str, Dict[int, List[MockTimelineItem]]] = {
            "video": {1: []},
            "audio": {1: []}
        }

    def GetName(self) -> str:
        return self._name

    def GetSetting(self, setting_name: str) -> str:
        if setting_name == "timelineFrameRate":
            return str(self._fps)
        return ""

    def GetStartTimecode(self) -> str:
        return "01:00:00:00"

    def GetTrackCount(self, track_type: str) -> int:
        return len(self._tracks.get(track_type, {}))

    def GetItemListInTrack(self, track_type: str, index: int) -> List[MockTimelineItem]:
        return self._tracks.get(track_type, {}).get(index, [])

    def AddItemToTrack(self, track_type: str, index: int, item: MockTimelineItem):
        if index not in self._tracks[track_type]:
            self._tracks[track_type][index] = []
        self._tracks[track_type][index].append(item)

    def Export(self, file_path: str, export_type: int, export_subtype: int) -> bool:
        """Serializes mock timeline state to a mock .drt JSON file."""
        os.makedirs(os.path.dirname(os.path.abspath(file_path)), exist_ok=True)
        data = {
            "mock_drt": True,
            "timeline_name": self._name,
            "fps": self._fps,
            "tracks": {}
        }
        for t_type, t_indices in self._tracks.items():
            data["tracks"][t_type] = {}
            for idx, items in t_indices.items():
                data["tracks"][t_type][idx] = [
                    {
                        "name": it.GetName(),
                        "file_path": it.GetMediaPoolItem().GetClipProperty("File Path"),
                        "start": it.GetStart(),
                        "end": it.GetEnd(),
                        "in_offset": it.GetLeftOffset()
                    }
                    for it in items
                ]
        with open(file_path, "w", encoding="utf-8") as f:
            json.dump(data, f, indent=2)
        return True


class MockFolder:
    def __init__(self, name: str):
        self._name = name
        self._subfolders: List["MockFolder"] = []

    def GetName(self) -> str:
        return self._name

    def GetSubFolderList(self) -> List["MockFolder"]:
        return self._subfolders

    def AddSubFolder(self, folder: "MockFolder"):
        self._subfolders.append(folder)


class MockMediaPool:
    def __init__(self):
        self._root_folder = MockFolder("Master")
        self._current_folder = self._root_folder

    def GetRootFolder(self) -> MockFolder:
        return self._root_folder

    def AddSubFolder(self, parent_folder: MockFolder, name: str) -> MockFolder:
        new_f = MockFolder(name)
        parent_folder.AddSubFolder(new_f)
        return new_f

    def SetCurrentFolder(self, folder: MockFolder):
        self._current_folder = folder

    def ImportTimelineFromFile(self, file_path: str, import_options: Optional[Dict[str, Any]] = None) -> Optional[MockTimeline]:
        if not os.path.exists(file_path):
            return None
        with open(file_path, "r", encoding="utf-8") as f:
            data = json.load(f)

        name = (import_options or {}).get("timelineName", data.get("timeline_name", "Imported Timeline"))
        imported_tl = MockTimeline(name, fps=data.get("fps", 24.0))

        # Reconstruct items with BRAND NEW unique IDs as verified by our Resolve behavior check
        for t_type, tracks in data.get("tracks", {}).items():
            for idx_str, items in tracks.items():
                idx = int(idx_str)
                for item_dict in items:
                    mpi = MockMediaPoolItem(item_dict["name"], item_dict["file_path"])
                    new_item = MockTimelineItem(
                        item_dict["name"],
                        mpi,
                        item_dict["start"],
                        item_dict["end"],
                        item_dict["in_offset"]
                    )
                    imported_tl.AddItemToTrack(t_type, idx, new_item)

        return imported_tl


class MockProject:
    def __init__(self, name: str = "TestProject"):
        self._name = name
        self._media_pool = MockMediaPool()
        self._timelines: List[MockTimeline] = []
        self._current_timeline: Optional[MockTimeline] = None

    def GetMediaPool(self) -> MockMediaPool:
        return self._media_pool

    def GetCurrentTimeline(self) -> Optional[MockTimeline]:
        return self._current_timeline

    def SetCurrentTimeline(self, timeline: MockTimeline) -> bool:
        self._current_timeline = timeline
        if timeline not in self._timelines:
            self._timelines.append(timeline)
        return True


class MockProjectManager:
    def __init__(self, project: MockProject):
        self._project = project

    def GetCurrentProject(self) -> MockProject:
        return self._project


class MockResolve:
    EXPORT_DRT = 1
    EXPORT_NONE = 0

    def __init__(self):
        self._project = MockProject()
        self._pm = MockProjectManager(self._project)

    def GetProjectManager(self) -> MockProjectManager:
        return self._pm
