"""
End-to-end integration test for VIT (Rust Core + Python DaVinci Adapter).
"""

import json
import os
import shutil
import subprocess
import tempfile
import unittest

WORKSPACE_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


class TestVitEndToEnd(unittest.TestCase):
    def setUp(self):
        self.temp_dir = tempfile.mkdtemp(prefix="vit_test_repo_")
        self.vit_bin = os.path.join(WORKSPACE_ROOT, "target", "debug", "vit")

    def tearDown(self):
        shutil.rmtree(self.temp_dir, ignore_errors=True)

    def run_vit(self, args, expect_success=True):
        cmd = [self.vit_bin] + args
        res = subprocess.run(
            cmd,
            cwd=self.temp_dir,
            capture_output=True,
            text=True
        )
        if expect_success and res.returncode != 0:
            raise RuntimeError(f"Command {' '.join(cmd)} failed with exit {res.returncode}:\n{res.stderr}\n{res.stdout}")
        return res

    def test_full_vit_lifecycle(self):
        if not os.path.exists(self.vit_bin):
            self.skipTest(f"VIT binary not found at {self.vit_bin}")

        # 1. vit init
        res = self.run_vit(["init"])
        self.assertIn("Initialized empty VIT repository", res.stdout)
        self.assertTrue(os.path.isdir(os.path.join(self.temp_dir, ".vit")))

        # 2. vit status
        res = self.run_vit(["status"])
        self.assertIn("On branch main", res.stdout)

        # 3. Create mock media and add to vault
        media_path = os.path.join(self.temp_dir, "test_clip_01.mov")
        with open(media_path, "wb") as f:
            f.write(b"RAW_VIDEO_FRAME_BYTES_SIMULATION_DATA_1234567890")

        res = self.run_vit(["vault", "add", media_path])
        self.assertIn("Vault registered", res.stdout)

        # 4. Verify vault integrity
        res = self.run_vit(["vault", "verify"])
        self.assertIn("All vault media references are verified intact", res.stdout)

        # 5. Create a snapshot v1 and commit
        snap_v1 = {
            "version": 1,
            "timeline_name": "Rough_Cut",
            "frame_rate": 24.0,
            "start_timecode": "01:00:00:00",
            "tracks": {
                "V1": {
                    "track_type": "video",
                    "index": 1,
                    "items": [
                        {
                            "id": "uuid-clip-001",
                            "source_hash": "blake3:mock_hash_1",
                            "name": "Clip 1",
                            "in_frame": 0,
                            "out_frame": 100,
                            "record_frame": 0,
                            "duration_frames": 100,
                            "after": None,
                            "split_from": None
                        }
                    ]
                }
            }
        }
        snap_file = os.path.join(self.temp_dir, "snap1.json")
        with open(snap_file, "w") as f:
            json.dump(snap_v1, f)

        res = self.run_vit(["commit", "-m", "First cut with Clip 1", "--snapshot", snap_file])
        self.assertIn("First cut with Clip 1", res.stdout)

        # 6. Branching
        res = self.run_vit(["branch", "alt-cut"])
        self.assertIn("Created branch 'alt-cut'", res.stdout)

        res = self.run_vit(["checkout", "alt-cut"])
        self.assertIn("Switched to 'alt-cut'", res.stdout)

        # 7. Commit on alt-cut (insert Clip 2)
        snap_v2 = {
            "version": 1,
            "timeline_name": "Alt_Cut",
            "frame_rate": 24.0,
            "start_timecode": "01:00:00:00",
            "tracks": {
                "V1": {
                    "track_type": "video",
                    "index": 1,
                    "items": [
                        {
                            "id": "uuid-clip-001",
                            "source_hash": "blake3:mock_hash_1",
                            "name": "Clip 1",
                            "in_frame": 0,
                            "out_frame": 100,
                            "record_frame": 0,
                            "duration_frames": 100,
                            "after": None,
                            "split_from": None
                        },
                        {
                            "id": "uuid-clip-002",
                            "source_hash": "blake3:mock_hash_2",
                            "name": "Clip 2",
                            "in_frame": 0,
                            "out_frame": 50,
                            "record_frame": 100,
                            "duration_frames": 50,
                            "after": "uuid-clip-001",
                            "split_from": None
                        }
                    ]
                }
            }
        }
        snap2_file = os.path.join(self.temp_dir, "snap2.json")
        with open(snap2_file, "w") as f:
            json.dump(snap_v2, f)

        res = self.run_vit(["commit", "-m", "Added Clip 2 on alt-cut", "--snapshot", snap2_file])
        self.assertIn("Added Clip 2 on alt-cut", res.stdout)

        # 8. Diff
        res = self.run_vit(["diff"])
        self.assertIn("insert_clip", res.stdout)
        self.assertIn("uuid-clip-002", res.stdout)

        # 9. Switch back to main and merge alt-cut
        res = self.run_vit(["checkout", "main"])
        self.assertIn("Switched to 'main'", res.stdout)

        res = self.run_vit(["merge", "alt-cut"])
        self.assertIn("Merged branch 'alt-cut' into main", res.stdout)

        # 10. Check log
        res = self.run_vit(["log"])
        self.assertIn("Merge branch 'alt-cut' into main", res.stdout)
        self.assertIn("First cut with Clip 1", res.stdout)


if __name__ == "__main__":
    unittest.main()
