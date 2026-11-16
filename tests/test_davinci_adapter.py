"""
Unit test suite for the DaVinci Resolve Studio adapter and ID mapper.
Runs against the MockResolve environment to verify all operations without requiring DaVinci Resolve.
"""

import os
import sys
import tempfile
import unittest

# Ensure Code/v-git is in python path
WORKSPACE_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if WORKSPACE_ROOT not in sys.path:
    sys.path.insert(0, WORKSPACE_ROOT)

from tests.mock_resolve import MockResolve, MockMediaPoolItem, MockTimelineItem, MockTimeline
from adapter.davinci.resolve_bridge import ResolveBridge
from adapter.davinci.id_mapper import IdMapper
from adapter.davinci.timeline_inspector import TimelineInspector
from adapter.davinci.drt_manager import DrtManager


class TestDavinciAdapter(unittest.TestCase):
    def setUp(self):
        self.temp_dir = tempfile.TemporaryDirectory()
        self.map_file = os.path.join(self.temp_dir.name, "resolve_id_map.json")
        self.id_mapper = IdMapper(self.map_file)

        self.mock_resolve = MockResolve()
        self.bridge = ResolveBridge(mock_instance=self.mock_resolve)

        # Setup mock project with 1 timeline and 2 clips on V1
        project = self.mock_resolve.GetProjectManager().GetCurrentProject()
        self.timeline = MockTimeline("Main_Cut", fps=24.0)

        self.clip_a = MockMediaPoolItem("Interview_A.mov", "/Volumes/Footage/Interview_A.mov")
        self.clip_b = MockMediaPoolItem("Broll_B.mov", "/Volumes/Footage/Broll_B.mov")

        # Item 1: Interview A, 0 to 120 frames (5s)
        self.item1 = MockTimelineItem("Clip1", self.clip_a, start_frame=0, end_frame=120, in_offset=24)
        # Item 2: Broll B, 120 to 240 frames
        self.item2 = MockTimelineItem("Clip2", self.clip_b, start_frame=120, end_frame=240, in_offset=0)

        self.timeline.AddItemToTrack("video", 1, self.item1)
        self.timeline.AddItemToTrack("video", 1, self.item2)
        project.SetCurrentTimeline(self.timeline)

        self.inspector = TimelineInspector(
            bridge=self.bridge,
            id_mapper=self.id_mapper,
            hash_resolver=lambda p: f"blake3:{os.path.basename(p)}"
        )
        self.drt_manager = DrtManager(bridge=self.bridge)

    def tearDown(self):
        self.temp_dir.cleanup()

    def test_inspect_timeline_creates_canonical_snapshot(self):
        snapshot = self.inspector.inspect_current_timeline()

        self.assertEqual(snapshot["version"], 1)
        self.assertEqual(snapshot["timeline_name"], "Main_Cut")
        self.assertEqual(snapshot["frame_rate"], 24.0)
        self.assertIn("V1", snapshot["tracks"])

        v1_items = snapshot["tracks"]["V1"]["items"]
        self.assertEqual(len(v1_items), 2)

        # First item should have after=None (head of track)
        self.assertIsNone(v1_items[0]["after"])
        self.assertEqual(v1_items[0]["source_hash"], "blake3:Interview_A.mov")

        # Second item should anchor to first item UUID
        self.assertEqual(v1_items[1]["after"], v1_items[0]["id"])
        self.assertEqual(v1_items[1]["source_hash"], "blake3:Broll_B.mov")

    def test_identity_preservation_across_session_and_drt_roundtrip(self):
        # 1. Take initial snapshot
        snapshot_v1 = self.inspector.inspect_current_timeline()
        v1_items = snapshot_v1["tracks"]["V1"]["items"]
        uuid_item1 = v1_items[0]["id"]
        uuid_item2 = v1_items[1]["id"]

        # 2. Export DRT sidecar
        drt_path = os.path.join(self.temp_dir.name, "sidecar_v1.drt")
        success = self.drt_manager.export_active_timeline(drt_path)
        self.assertTrue(success)
        self.assertTrue(os.path.exists(drt_path))

        # 3. Simulate branch checkout: import DRT as a new timeline
        new_timeline = self.drt_manager.import_and_switch(drt_path, branch_name="v1_checkout")
        self.assertIsNotNone(new_timeline)
        self.assertEqual(new_timeline.GetName(), "vit/v1_checkout")

        # Verify that Resolve created new unique IDs for the items in the new timeline
        imported_items = new_timeline.GetItemListInTrack("video", 1)
        self.assertNotEqual(imported_items[0].GetUniqueId(), self.item1.GetUniqueId())

        # 4. Re-inspect the imported timeline and ensure VIT UUIDs are restored via heuristic matching
        snapshot_restored = self.inspector.inspect_current_timeline()
        restored_v1_items = snapshot_restored["tracks"]["V1"]["items"]

        self.assertEqual(restored_v1_items[0]["id"], uuid_item1)
        self.assertEqual(restored_v1_items[1]["id"], uuid_item2)
        self.assertIsNone(restored_v1_items[0]["after"])
        self.assertEqual(restored_v1_items[1]["after"], uuid_item1)


if __name__ == "__main__":
    unittest.main()
