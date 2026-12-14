"""
Integration tests for VIT 3-way merge conflict detection and resolution rules.
"""

import copy
import json
import os
import shutil
import subprocess
import tempfile
import unittest

WORKSPACE_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


class TestVitMergeScenarios(unittest.TestCase):
    def setUp(self):
        self.temp_dir = tempfile.mkdtemp(prefix="vit_merge_test_")
        env_bin = os.environ.get("V_GIT_BIN") or os.environ.get("VIT_BIN")
        if env_bin and os.path.exists(env_bin):
            self.vit_bin = env_bin
        else:
            rel = os.path.join(WORKSPACE_ROOT, "target", "release", "v-git")
            dbg = os.path.join(WORKSPACE_ROOT, "target", "debug", "v-git")
            self.vit_bin = dbg if os.path.exists(dbg) else rel

    def tearDown(self):
        shutil.rmtree(self.temp_dir, ignore_errors=True)

    def run_vit(self, args):
        return subprocess.run(
            [self.vit_bin] + args,
            cwd=self.temp_dir,
            capture_output=True,
            text=True
        )

    def test_conflicting_trims_halt_merge(self):
        self.run_vit(["init"])

        # Base commit
        base_snap = {
            "version": 1,
            "timeline_name": "BaseCut",
            "frame_rate": 24.0,
            "start_timecode": "01:00:00:00",
            "tracks": {
                "V1": {
                    "track_type": "video",
                    "index": 1,
                    "items": [
                        {
                            "id": "uuid-clip-1",
                            "source_hash": "blake3:source_1",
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
        snap1_file = os.path.join(self.temp_dir, "base.json")
        with open(snap1_file, "w") as f:
            json.dump(base_snap, f)
        self.run_vit(["commit", "-m", "Base commit", "--snapshot", snap1_file])

        # Branch A: Trim clip to in_frame=20
        self.run_vit(["branch", "branch-a"])
        self.run_vit(["checkout", "branch-a"])
        snap_a = copy.deepcopy(base_snap)
        snap_a["tracks"]["V1"]["items"][0]["in_frame"] = 20
        snap_a["tracks"]["V1"]["items"][0]["duration_frames"] = 80
        snap_a_file = os.path.join(self.temp_dir, "snap_a.json")
        with open(snap_a_file, "w") as f:
            json.dump(snap_a, f)
        self.run_vit(["commit", "-m", "Branch A trim", "--snapshot", snap_a_file])

        # Branch B: Trim clip to in_frame=40 (conflicting trim!)
        self.run_vit(["checkout", "main"])
        self.run_vit(["branch", "branch-b"])
        self.run_vit(["checkout", "branch-b"])
        snap_b = copy.deepcopy(base_snap)
        snap_b["tracks"]["V1"]["items"][0]["in_frame"] = 40
        snap_b["tracks"]["V1"]["items"][0]["duration_frames"] = 60
        snap_b_file = os.path.join(self.temp_dir, "snap_b.json")
        with open(snap_b_file, "w") as f:
            json.dump(snap_b, f)
        self.run_vit(["commit", "-m", "Branch B trim", "--snapshot", snap_b_file])

        # Merge branch-a into branch-b
        res = self.run_vit(["merge", "branch-a"])
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("Automatic merge failed", res.stdout)
        self.assertIn("Both branches trimmed the same clip differently", res.stdout)


if __name__ == "__main__":
    unittest.main()
