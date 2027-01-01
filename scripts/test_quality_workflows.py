"""Source-level workflow contracts complement executable integration tests."""
import os
import pathlib
import re
import subprocess
import tempfile
import tomllib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]


class QualityWorkflowTests(unittest.TestCase):
    def test_postgres_is_healthy_and_has_bounded_shared_memory(self):
        workflow = (ROOT / ".github/workflows/ci.yaml").read_text()
        runtime = workflow.split("\n  integration:\n", 1)[1]
        self.assertIn("image: postgres:18", runtime)
        self.assertIn("--shm-size=1g", runtime)
        self.assertIn('--health-cmd "pg_isready -U costtorch -d costtorch_test"', runtime)
        self.assertIn("127.0.0.1:${{ job.services.postgres.ports['5432'] }}/costtorch_test", runtime)

    def test_integration_is_supervised_without_logging_database_credentials(self):
        workflow = (ROOT / ".github/workflows/ci.yaml").read_text()
        runtime = workflow.split("\n  integration:\n", 1)[1]
        command = "python3 scripts/database_tests.py --workspace --all-features --locked --no-fail-fast -- --include-ignored"
        self.assertIn(command, runtime)
        self.assertNotIn("    needs:", runtime, "Runtime tests can start alongside static checks")
        configuration = tomllib.loads((ROOT / "mise.toml").read_text())
        self.assertEqual(configuration["tasks"]["test:all"]["run"], command)
        self.assertNotIn('echo "DATABASE_URL=$DATABASE_URL"', workflow)
        self.assertIn("python3 -m unittest discover -s scripts", workflow)

    def test_cold_builds_share_bounded_defaults_without_disabling_checks(self):
        workflow = (ROOT / ".github/workflows/ci.yaml").read_text()
        environment = workflow.split("\nenv:\n", 1)[1].split("\njobs:\n", 1)[0]
        self.assertIn('CARGO_BUILD_JOBS: "2"', environment)
        self.assertIn('RUSTFLAGS: "-D warnings"', environment)
        self.assertIn('RUSTDOCFLAGS: "-D warnings"', environment)
        for variable in ("CARGO_INCREMENTAL", "CARGO_PROFILE_DEV_DEBUG", "CARGO_PROFILE_TEST_DEBUG"):
            self.assertRegex(environment, rf"""(?m)^  {variable}: ["']0["']$""")
            self.assertEqual(workflow.count(f"{variable}:"), 1)
        self.assertNotIn("DEBUG_ASSERTIONS", workflow)
        self.assertNotIn("OVERFLOW_CHECKS", workflow)
        for job, mode in (("rust", "static"), ("integration", "integration"), ("supply-chain", "policy")):
            body = re.split(r"\n  [\w-]+:\n", workflow.split(f"\n  {job}:\n", 1)[1], maxsplit=1)[0]
            self.assertIn(f"bash scripts/ci_rust.sh {mode}", body)
        self.assertNotIn("sh.rustup.rs", workflow)
        installer = (ROOT / "scripts/ci_rust.sh").read_text()
        self.assertIn("rust-toolchain.toml", installer)
        self.assertIn("--component clippy,rustfmt", installer)
        self.assertIn("--print target-libdir", installer)
        self.assertIn('test -x "$driver/ld.lld"', installer)
        self.assertIn("RUSTFLAGS=$RUSTFLAGS -C link-arg=-B$driver -C link-arg=-fuse-ld=lld", installer)
        self.assertIn("-Wl,--threads=$CARGO_BUILD_JOBS", installer)

    def test_rust_build_limits_artifacts_without_disabling_checks(self):
        workflow = (ROOT / ".github/workflows/ci.yaml").read_text()
        rust = workflow.split("\n  rust:\n", 1)[1].split("\n  supply-chain:\n", 1)[0]
        self.assertIn("cargo fmt --all -- --check", rust)
        self.assertIn("cargo clippy --workspace --all-targets --all-features --locked -- -D warnings", rust)
        self.assertNotIn("cargo test ", rust, "Only the supervised job builds and runs test executables")
        self.assertIn("cargo doc --workspace --all-features --locked --no-deps", rust)
        self.assertIn("if: always()", rust)
        self.assertIn("df -h . /tmp", rust)

    def test_bad_bootstrap_digest_stops_before_install(self):
        with tempfile.TemporaryDirectory() as tmp:
            temp = pathlib.Path(tmp)
            for name, body in {
                "uname": "echo x86_64",
                "curl": 'for arg do out="$arg"; done; echo "touch $MARKER" > "$out"',
            }.items():
                tool = temp / name
                tool.write_text("#!/bin/sh\n" + body + "\n")
                tool.chmod(0o700)
            marker = temp / "ran-installer"
            result = subprocess.run(
                ["bash", "scripts/ci_rust.sh", "static"], cwd=ROOT,
                env={**os.environ, "PATH": tmp + os.pathsep + os.environ["PATH"], "MARKER": str(marker)},
                text=True, capture_output=True,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("Invalid rustup-init checksum", result.stderr)
            self.assertFalse(marker.exists())

    def test_ui_gate_runs_fast_frontend_and_contract_tests_without_browser(self):
        workflow = (ROOT / ".github/workflows/ci.yaml").read_text()
        ui = workflow.split("\n  ui:\n", 1)[1].split("\n  # PostgreSQL integration tests.", 1)[0]
        self.assertIn("node-version: 22", ui)
        self.assertIn("run: npm ci", ui)
        self.assertNotIn("cache: npm", ui)
        self.assertIn("npm run ui:test", ui)
        self.assertIn("python3 -m unittest discover -s scripts", ui)
        self.assertIn('diff -qr "$original_ui/committed" ui', ui)
        self.assertIn("COPY ui/ ui/", (ROOT / "Dockerfile").read_text())
        self.assertIn("python3 -m unittest discover -s tests/deploy -v", ui)
        self.assertNotIn("chromium", ui)
        self.assertNotIn("npm run ui:browser", ui)

    def test_supply_chain_installs_policy_tools_without_compiling(self):
        workflow = (ROOT / ".github/workflows/ci.yaml").read_text()
        supply_chain = workflow.split("\n  supply-chain:\n", 1)[1].split("\n  ui:\n", 1)[0]
        self.assertIn("sh scripts/install-ci-policy-tools.sh", supply_chain)
        self.assertNotIn("cargo install", supply_chain)
        self.assertNotIn("actions/cache@", supply_chain)
        self.assertIn("cargo audit --deny warnings", supply_chain)
        self.assertIn("cargo deny check", supply_chain)

    def test_workspace_and_builds_use_the_same_rust_release(self):
        toolchain = tomllib.loads((ROOT / "rust-toolchain.toml").read_text())["toolchain"]
        channel = toolchain["channel"]
        self.assertRegex(channel, r"^\d+\.\d+\.\d+$")
        self.assertEqual(tomllib.loads((ROOT / "mise.toml").read_text())["tools"]["rust"], channel)
        dockerfile = (ROOT / "Dockerfile").read_text()
        self.assertRegex(dockerfile, rf"(?m)^FROM --platform=\$BUILDPLATFORM docker\.io/library/rust:{re.escape(channel)}-bookworm@sha256:[a-f0-9]{{64}} AS builder$")
        self.assertIn(f'rustc --version | cut -d\' \' -f2)" = "{channel}"', dockerfile)

        workspace = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]
        self.assertEqual(workspace["package"]["rust-version"], channel.rsplit(".", 1)[0])
        for member in workspace["members"]:
            with self.subTest(member=member):
                manifest = tomllib.loads((ROOT / member / "Cargo.toml").read_text())
                self.assertEqual(manifest["package"]["rust-version"], {"workspace": True})

    def test_development_uses_the_database_supervisor(self):
        configuration = tomllib.loads((ROOT / "mise.toml").read_text())
        command = configuration["tasks"]["test:e2e"]["run"]
        self.assertIn("scripts/database_tests.py", command)
        self.assertNotIn('/costtorch_test"', command)

    def test_public_checks_are_read_only_and_do_not_deploy(self):
        workflow = (ROOT / ".github/workflows/ci.yaml").read_text()
        self.assertIn("permissions:\n  contents: read", workflow)
        self.assertNotRegex(workflow, r"secrets\.|: write|pull_request_target|docker (login|push)|kubectl")
        self.assertEqual(workflow.count("runs-on: ubuntu-24.04"), 4)
        self.assertEqual(workflow.count("persist-credentials: false"), 4)
        for action in re.findall(r"uses: (\S+)", workflow):
            self.assertRegex(action, r"^actions/[\w-]+@[0-9a-f]{40}$")
        self.assertIn("docker compose config --quiet", workflow)
        self.assertIn("docker build --check .", workflow)


if __name__ == "__main__":
    unittest.main()
