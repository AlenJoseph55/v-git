"""
DRT Manager for DaVinci Resolve Studio.
Handles lossless timeline exports and imports via .drt sidecars.
"""

import os
from typing import Optional, Any


class DrtManager:
    def __init__(self, bridge):
        self.bridge = bridge

    def export_active_timeline(self, target_drt_path: str) -> bool:
        """
        Exports the currently active timeline to a .drt file.
        Returns True on success.
        """
        timeline = self.bridge.get_current_timeline()
        resolve = self.bridge.resolve

        os.makedirs(os.path.dirname(os.path.abspath(target_drt_path)), exist_ok=True)
        # resolve.EXPORT_DRT is 1 in Resolve Studio API
        export_type = getattr(resolve, "EXPORT_DRT", 1)
        export_subtype = getattr(resolve, "EXPORT_NONE", 0)

        success = timeline.Export(target_drt_path, export_type, export_subtype)
        return bool(success)

    def import_and_switch(self, drt_path: str, branch_name: str) -> Any:
        """
        Imports a DRT file as a new timeline and switches the active view to it.
        Isolates import inside a dedicated '.vit' bin in Media Pool to avoid clutter.
        """
        if not os.path.exists(drt_path):
            raise FileNotFoundError(f"DRT sidecar not found at: {drt_path}")

        media_pool = self.bridge.get_media_pool()
        project = self.bridge.get_current_project()
        root_folder = media_pool.GetRootFolder()

        # Find or create a dedicated .vit bin
        vit_folder = None
        subfolders = root_folder.GetSubFolderList() or []
        for sf in subfolders:
            if sf.GetName() == ".vit":
                vit_folder = sf
                break

        if not vit_folder:
            vit_folder = media_pool.AddSubFolder(root_folder, ".vit")

        media_pool.SetCurrentFolder(vit_folder)

        import_options = {
            "timelineName": f"vit/{branch_name}",
            "importSourceClips": False  # Vault already links footage
        }

        new_timeline = media_pool.ImportTimelineFromFile(drt_path, import_options)
        if not new_timeline:
            # Fallback retry with default options
            new_timeline = media_pool.ImportTimelineFromFile(drt_path)

        if not new_timeline:
            raise RuntimeError(f"Failed to import DRT from {drt_path}")

        # Switch editor view
        project.SetCurrentTimeline(new_timeline)
        return new_timeline
