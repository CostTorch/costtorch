"""Operator patches bind only the reader profile and preserve serving settings."""

import json
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]


class GarageProfilePatchTests(unittest.TestCase):
    def test_api_patch_uses_only_reader_references(self):
        patch = json.loads((ROOT / "deploy/k8s/garage-demo-api-patch.json").read_text())
        self.assertEqual(set(patch), {"spec"})
        container, = patch["spec"]["template"]["spec"]["containers"]
        self.assertEqual(set(container), {"name", "env"})
        self.assertEqual(container["name"], "costtorch")
        entries = {item["name"]: item for item in container["env"]}
        self.assertEqual(set(entries), {
            "COSTTORCH_S3_CONNECTION_PROFILES", "COSTTORCH_GARAGE_READ_ACCESS_KEY_ID",
            "COSTTORCH_GARAGE_READ_SECRET_ACCESS_KEY",
        })
        for item in container["env"]:
            self.assertEqual(set(item), {"name", "valueFrom"})
        self.assertEqual(entries["COSTTORCH_S3_CONNECTION_PROFILES"]["valueFrom"], {
            "configMapKeyRef": {"name": "costtorch-garage-profiles", "key": "reader.json"},
        })
        for name in ("COSTTORCH_GARAGE_READ_ACCESS_KEY_ID", "COSTTORCH_GARAGE_READ_SECRET_ACCESS_KEY"):
            self.assertEqual(entries[name]["valueFrom"]["secretKeyRef"]["name"], "costtorch-garage-reader")

    def test_source_is_strict_declared_and_matches_publisher_scope(self):
        source = json.loads((ROOT / "deploy/k8s/garage-demo-source.json").read_text())
        self.assertEqual(source["connector"], "s3")
        self.assertTrue(source["enabled"])
        config = source["config"]
        self.assertEqual(config["profile_id"], "garage-demo")
        self.assertEqual(config["bucket"], "costtorch-demo-focus")
        self.assertEqual(config["prefix"], "focus/demo-v2/")
        self.assertTrue(config["strict_mode"])
        self.assertEqual(config["focus_version_declared"], "1.4")
        self.assertIsNone(config["expected_dataset"])
        self.assertGreater(config["expected_drop_interval_seconds"], 86400)
        self.assertGreaterEqual(config["settle_delay_seconds"], 120)

    def test_legacy_stream_is_preserved_as_a_paused_source(self):
        source = json.loads((ROOT / "deploy/k8s/garage-demo-legacy-source.json").read_text())
        self.assertEqual(source["name"], "Garage daily FOCUS demo")
        self.assertFalse(source["enabled"])
        self.assertEqual(source["config"]["prefix"], "focus/daily-v1/")
        self.assertEqual(source["config"]["expected_dataset"], "cost_and_usage")


if __name__ == "__main__":
    unittest.main()
