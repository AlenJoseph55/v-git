"""
End-to-end integration tests for the VIT CLI and native Kdenlive workflow.
"""

import json
import os
import shutil
import subprocess
import tempfile
import unittest

WORKSPACE_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def resolve_vit_bin() -> str:
    env_bin = os.environ.get("V_GIT_BIN") or os.environ.get("VIT_BIN")
    if env_bin and os.path.exists(env_bin):
        return env_bin
    for profile in ("debug", "release"):
        cand = os.path.join(WORKSPACE_ROOT, "target", profile, "v-git")
        if os.path.exists(cand):
            return cand
    return os.path.join(WORKSPACE_ROOT, "target", "debug", "v-git")


class TestVitEndToEnd(unittest.TestCase):
    def setUp(self):
        self.temp_dir = tempfile.mkdtemp(prefix="vit_test_repo_")
        self.vit_bin = resolve_vit_bin()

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
        self.assertTrue(os.path.exists(self.vit_bin), f"VIT binary not found at {self.vit_bin}; run cargo build first")

        # 1. v-git init
        res = self.run_vit(["init"])
        self.assertIn("Initialized empty v-git repository", res.stdout)
        self.assertTrue(os.path.isdir(os.path.join(self.temp_dir, ".v-git")))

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

    def test_kdenlive_native_workflow_trim_dirty_guard_and_vault(self):
        self.assertTrue(os.path.exists(self.vit_bin), f"VIT binary not found at {self.vit_bin}; run cargo build first")

        media_file = os.path.join(self.temp_dir, "interview.mp4")
        with open(media_file, "wb") as f:
            f.write(b"KDENLIVE_MEDIA_BYTES_123456")

        kdenlive_xml = f"""<?xml version='1.0' encoding='utf-8'?>
<mlt LC_NUMERIC="C" version="7.24.0" root="{self.temp_dir}" title="Demo">
  <profile frame_rate_num="24" frame_rate_den="1"/>
  <chain id="chain0">
    <property name="resource">interview.mp4</property>
    <property name="kdenlive:id">4</property>
    <property name="kdenlive:clipname">Interview A</property>
  </chain>
  <playlist id="playlist_v1">
    <entry producer="chain0" in="0" out="95"/>
  </playlist>
  <tractor id="seq_main">
    <property name="kdenlive:sequenceproperties.name">Main Sequence</property>
    <track producer="black_track"/>
    <track producer="playlist_v1"/>
  </tractor>
  <tractor id="project_tractor">
    <property name="kdenlive:projectTractor">1</property>
    <track producer="seq_main"/>
  </tractor>
</mlt>"""
        proj_path = os.path.join(self.temp_dir, "demo.kdenlive")
        with open(proj_path, "w", encoding="utf-8") as f:
            f.write(kdenlive_xml)

        # 1. vit init auto-detects demo.kdenlive
        res = self.run_vit(["init"])
        self.assertIn("Configured adapter: kdenlive (project: demo.kdenlive)", res.stdout)

        # 2. v-git commit auto-registers media in vault
        self.run_vit(["commit", "-m", "Initial Kdenlive cut"])
        vault_json = os.path.join(self.temp_dir, ".v-git", "vault.json")
        with open(vault_json, "r", encoding="utf-8") as f:
            vault_data = json.load(f)
        self.assertEqual(len(vault_data["assets"]), 1)

        # 3. Branch, trim clip, commit, and verify trim_clip is detected
        self.run_vit(["branch", "alt-cut"])
        self.run_vit(["checkout", "alt-cut", "--no-reload"])
        with open(proj_path, "w", encoding="utf-8") as f:
            f.write(kdenlive_xml.replace('in="0" out="95"', 'in="12" out="95"'))
        self.run_vit(["commit", "-m", "Trimmed intro"])

        # Compare main -> alt-cut ops (accepting branch names directly) and validate ops.json format
        diff_res = self.run_vit(["diff", "main", "alt-cut"])
        self.assertIn("[trim_clip]", diff_res.stdout)

        with open(os.path.join(self.temp_dir, ".v-git", "branches.json"), "r", encoding="utf-8") as f:
            branches = json.load(f)
        ops_path = os.path.join(self.temp_dir, ".v-git", "versions", branches["alt-cut"], "ops.json")
        with open(ops_path, "r", encoding="utf-8") as f:
            ops_data = json.load(f)
        self.assertIsInstance(ops_data, list)
        self.assertTrue(any(op.get("op") == "trim_clip" for op in ops_data))

        # 4. Dirty working tree guard blocks checkout without --force
        with open(proj_path, "w", encoding="utf-8") as f:
            f.write(kdenlive_xml.replace('in="0" out="95"', 'in="30" out="95"'))
        blocked = self.run_vit(["checkout", "main", "--no-reload"], expect_success=False)
        self.assertNotEqual(blocked.returncode, 0)
        self.assertIn("Uncommitted changes", blocked.stderr)

        # 5. --force discards dirty changes and restores main's sidecar
        self.run_vit(["checkout", "main", "--no-reload", "--force"])
        with open(proj_path, "r", encoding="utf-8") as f:
            restored = f.read()
        self.assertIn('in="0" out="95"', restored)

        # 6. Merge alt-cut into main with --strategy-sidecar theirs & verify clean working tree
        self.run_vit(["merge", "alt-cut", "--strategy-sidecar", "theirs"])
        status_res = self.run_vit(["status"])
        self.assertIn("Working tree clean", status_res.stdout)
        with open(proj_path, "r", encoding="utf-8") as f:
            merged_proj = f.read()
        self.assertIn('in="12" out="95"', merged_proj)


if __name__ == "__main__":
    unittest.main()
