"""Check the inputs shipped with a source release, without remote access."""
import hashlib
import json
from pathlib import Path
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[1]


class DistributionTests(unittest.TestCase):
    def test_generator_is_a_local_unmodified_snapshot(self):
        workspace = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]
        generator = workspace["dependencies"]["costtorch-generate"]
        self.assertNotIn("git", generator)
        folder = ROOT / generator["path"]
        checksums = json.loads((folder / ".cargo-checksum.json").read_text())["files"]
        for name, digest in checksums.items():
            with self.subTest(name=name):
                self.assertEqual(hashlib.sha256((folder / name).read_bytes()).hexdigest(), digest)
        self.assertEqual({f.relative_to(folder).as_posix() for f in (folder / "src").rglob("*")
                          if f.is_file()}, {name for name in checksums if name.startswith("src/")})

    def test_license_metadata_agrees(self):
        workspace = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]
        vendor = tomllib.loads((ROOT / "vendor/costtorch-generator/Cargo.toml").read_text())
        workspace_license = workspace["package"]["license"]
        self.assertEqual(workspace_license, "Apache-2.0")
        self.assertEqual(vendor["package"]["license"], workspace_license)
        for path in (ROOT / "LICENSE", ROOT / "vendor/costtorch-generator/LICENSE"):
            license_text = path.read_text()
            self.assertIn("Apache License", license_text)
            self.assertIn("Version 2.0, January 2004", license_text)
        self.assertEqual(json.loads((ROOT / "package.json").read_text())["license"],
                         workspace_license)

        lock = json.loads((ROOT / "package-lock.json").read_text())
        self.assertEqual(lock["packages"][""]["license"], workspace_license)
        self.assertIn(f'org.opencontainers.image.licenses="{workspace_license}"',
                      (ROOT / "Dockerfile").read_text())
        self.assertTrue((ROOT / "ui/third-party-licenses.txt").read_text().startswith("# Licenses"))

    def test_local_demo_does_not_publish_ports_on_external_interfaces(self):
        compose = (ROOT / "docker-compose.yml").read_text()
        for binding in ("127.0.0.1:5433:5432", "127.0.0.1:8080:8080"):
            self.assertIn(f'- "{binding}"', compose)
        app = compose.split("\n  costtorch:\n", 1)[1]
        self.assertIn("    build:", app)
        self.assertNotIn("    image:", app)
