"""Check release build inputs and cache boundaries without a Docker daemon."""

from pathlib import Path
import re
import shlex
import tomllib
import unittest


ROOT = Path(__file__).resolve().parents[2]
DOCKERFILE = (ROOT / "Dockerfile").read_text()
BUILDER = DOCKERFILE.split(" AS builder\n", 1)[1].split("\nFROM ", 1)[0]


class BuildInputTests(unittest.TestCase):
    def test_zig_archive_is_verified_before_extraction(self):
        for arch in ("x86_64", "aarch64"):
            self.assertRegex(BUILDER, rf"ZIG_ARCH={arch}; ZIG_SHA256=[0-9a-f]{{64}} ;;")
        check = BUILDER.index('echo "${ZIG_SHA256}  /tmp/zig.tar.xz" | sha256sum -c -')
        self.assertLess(BUILDER.index("-o /tmp/zig.tar.xz"), check)
        self.assertLess(check, BUILDER.index("&& tar -xf /tmp/zig.tar.xz"))

    def test_only_api_and_cli_rebuild_for_ui_or_revision_changes(self):
        build = "cargo zigbuild --locked --release --target $(uname -m)-unknown-linux-musl -p costtorch-cli -p costtorch-generate"
        clean = "cargo clean --locked --release --target $(uname -m)-unknown-linux-musl"
        manifests, upstream, final, _ = BUILDER.split(build)
        self.assertIn(f"{clean} --workspace", upstream)
        self.assertIn(f"{clean} -p costtorch-api -p costtorch-cli", final)
        self.assertIn("COPY specifications/ specifications/", upstream)
        self.assertIn("COPY vendor/costtorch-generator/ vendor/costtorch-generator/", manifests)
        workspace = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]
        for member in workspace["members"]:
            with self.subTest(member=member):
                self.assertIn(f"COPY {member}/Cargo.toml {member}/Cargo.toml", manifests)
                stage = final if member in ("crates/costtorch-api", "crates/costtorch-cli") else upstream
                self.assertLess(stage.index(clean), stage.index(f"COPY {member}/ {member}/"))
        for instruction in ("COPY ui/ ui/", "COPY migrations/ migrations/", "ARG COSTTORCH_GIT_SHA"):
            self.assertIn(instruction, final)
            self.assertNotIn(instruction, manifests + upstream)

    def test_build_context_only_allows_release_inputs(self):
        rules = [line for line in (ROOT / ".dockerignore").read_text().splitlines()
                 if line and not line.startswith("#")]
        self.assertEqual(rules[0], "**")
        self.assertEqual({rule for rule in rules if rule.startswith("!")}, {
            "!Cargo.toml", "!Cargo.lock", "!crates/", "!tools/costtorch-generate/",
            "!LICENSE", "!THIRD_PARTY.md", "!vendor/costtorch-generator/",
            "!specifications/", "!migrations/", "!ui/", "!deploy/k8s/publish-demo-daily.sh",
        })
        exclusions = rules[max(i for i, rule in enumerate(rules) if rule.startswith("!")) + 1:]
        self.assertIn("**/.env", exclusions)
        self.assertIn("**/.env.*", exclusions)
        self.assertIn("COPY LICENSE THIRD_PARTY.md /usr/share/doc/costtorch/", DOCKERFILE)

    def test_embedded_rust_inputs_are_copied_to_the_builder(self):
        copies = []
        for line in BUILDER.splitlines():
            if not line.startswith("COPY "):
                continue
            fields = shlex.split(line)[1:]
            if any(field.startswith("--from=") for field in fields):
                continue
            destination = (ROOT / fields[-1]).resolve()
            for source in fields[:-1]:
                original = (ROOT / source).resolve()
                copied = destination if original.is_dir() else destination / original.name
                if not original.is_dir() and not fields[-1].endswith("/"):
                    copied = destination
                copies.append((original, copied))

        includes = re.compile(r'include_(?:str|bytes)!\(\s*"([^"\n]+)"\s*,?\s*\)')
        missing = []
        for directory in (ROOT / "crates", ROOT / "tools"):
            for rust in directory.rglob("*.rs"):
                for name in includes.findall(rust.read_text()):
                    required = (rust.parent / name).resolve()
                    self.assertTrue(required.is_file(), f"Missing source file: {required}")
                    available = any(
                        (required == original and copied == required)
                        or (original.is_dir() and required.is_relative_to(original)
                            and copied / required.relative_to(original) == required)
                        for original, copied in copies
                    )
                    if not available:
                        missing.append(str(required.relative_to(ROOT)))
        self.assertFalse(missing, f"Embedded files absent from builder: {sorted(set(missing))}")


if __name__ == "__main__":
    unittest.main()
