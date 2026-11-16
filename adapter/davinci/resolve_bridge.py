"""
Bridge module for connecting to DaVinci Resolve Studio scripting API.
Supports live Resolve Studio instance as well as mock mode for testing.
"""

import os
import sys
from typing import Any, Optional


class ResolveBridge:
    def __init__(self, mock_instance: Optional[Any] = None):
        self._resolve = mock_instance
        self._project_manager = None
        self._current_project = None
        self._media_pool = None

    def connect(self) -> bool:
        """Connect to DaVinci Resolve Studio API."""
        if self._resolve is not None:
            return True

        # Check standard macOS scripting locations
        script_module_path = os.getenv(
            "RESOLVE_SCRIPT_API",
            "/Library/Application Support/Blackmagic Design/DaVinci Resolve/Developer/Scripting/Modules"
        )
        if script_module_path not in sys.path and os.path.exists(script_module_path):
            sys.path.append(script_module_path)

        try:
            import DaVinciResolveScript as bmd  # type: ignore
            self._resolve = bmd.scriptapp("Resolve")
            if not self._resolve:
                return False
            return True
        except ImportError:
            return False

    @property
    def resolve(self) -> Any:
        return self._resolve

    def get_project_manager(self) -> Any:
        if not self._resolve:
            raise RuntimeError("Not connected to DaVinci Resolve Studio.")
        return self._resolve.GetProjectManager()

    def get_current_project(self) -> Any:
        pm = self.get_project_manager()
        project = pm.GetCurrentProject()
        if not project:
            raise RuntimeError("No project currently open in DaVinci Resolve.")
        return project

    def get_current_timeline(self) -> Any:
        project = self.get_current_project()
        timeline = project.GetCurrentTimeline()
        if not timeline:
            raise RuntimeError("No active timeline currently open in DaVinci Resolve.")
        return timeline

    def get_media_pool(self) -> Any:
        project = self.get_current_project()
        return project.GetMediaPool()
