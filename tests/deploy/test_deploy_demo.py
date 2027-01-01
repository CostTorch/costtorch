"""Exercise the demo deployment boundary without contacting infrastructure."""

import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "deploy/k8s/deploy-demo.sh"
SHA = "abcdef12" + "3" * 32
IMAGE = "registry.example.test:5000/org/demo:abcdef12"

FAKE_COMMAND = r'''#!/usr/bin/env python3
import json
import os
import re
import sys

os.chdir(os.environ["FAKE_ROOT"])
publisher_command = ["/bin/sh", "/usr/local/bin/costtorch-publish-demo-daily"]
publisher_args = ["--profile-id", "garage-demo-writer", "--bucket", "costtorch-demo-focus",
                  "--prefix", "focus/demo-v2/", "--days", "7", "--scale-bps", "10000",
                  "--stream", "full", "--start-at", "2026-01-01T00:00:00Z",
                  "--annual-run-rate", "2000000",
                  "--staggered"]
publisher_env = [
    {"name": "DATABASE_URL", "valueFrom": {"secretKeyRef": {"name": "costtorch-database-url", "key": "DATABASE_URL"}}},
    {"name": "COSTTORCH_S3_CONNECTION_PROFILES", "valueFrom": {"configMapKeyRef": {"name": "costtorch-garage-profiles", "key": "writer.json"}}},
    {"name": "COSTTORCH_GARAGE_WRITE_ACCESS_KEY_ID", "valueFrom": {"secretKeyRef": {"name": "costtorch-garage-writer", "key": "AWS_ACCESS_KEY_ID"}}},
    {"name": "COSTTORCH_GARAGE_WRITE_SECRET_ACCESS_KEY", "valueFrom": {"secretKeyRef": {"name": "costtorch-garage-writer", "key": "AWS_SECRET_ACCESS_KEY"}}},
]
reader_env = [
    {"name": "COSTTORCH_S3_CONNECTION_PROFILES", "valueFrom": {"configMapKeyRef": {"name": "costtorch-garage-profiles", "key": "reader.json"}}},
    {"name": "COSTTORCH_GARAGE_READ_ACCESS_KEY_ID", "valueFrom": {"secretKeyRef": {"name": "costtorch-garage-reader", "key": "AWS_ACCESS_KEY_ID"}}},
    {"name": "COSTTORCH_GARAGE_READ_SECRET_ACCESS_KEY", "valueFrom": {"secretKeyRef": {"name": "costtorch-garage-reader", "key": "AWS_SECRET_ACCESS_KEY"}}},
]
with open("state.json") as state_file:
    state = json.load(state_file)
for key, value in {"publisher_suspend": False, "publisher_image": "old",
                   "publisher_schedule": "old", "publisher_timezone": "old",
                   "publisher_command": publisher_command, "publisher_args": publisher_args,
                   "publisher_env": publisher_env}.items():
    state.setdefault(key, value)
state.setdefault("legacy_exists", not bool(os.environ.get("FAKE_NO_CRON")))
state.setdefault("publisher_exists", bool(os.environ.get("FAKE_PUBLISHER")))
tool = os.path.basename(sys.argv[0])
args = sys.argv[1:]
if tool == "kubectl":
    assert args.pop(0) == "--context=demo-cluster"
if tool == "curl":
    assert args[-1].startswith("https://cost.example.test:8443/api/v1/")
stdin = sys.stdin.read() if "-f" in args and args[args.index("-f") + 1] == "-" else ""
with open("calls.jsonl", "a") as output:
    output.write(json.dumps({"tool": tool, "args": args, "stdin": stdin}) + "\n")

def finish(value="", code=0):
    with open("state.json", "w") as state_file:
        json.dump(state, state_file)
    print(value, end="")
    sys.exit(code)

if tool == "curl":
    if "/ingestion/sources?" in args[-1]:
        mode = os.environ.get("FAKE_GARAGE_SOURCE", "active")
        state["source_checks"] = state.get("source_checks", 0) + 1
        if mode == "network" or (mode == "transient" and state["source_checks"] == 1):
            finish("network unavailable", 22)
        if mode == "malformed":
            finish("not-json")
        connection = {"profile_id": "garage-demo", "bucket": "costtorch-demo-focus",
                      "prefix": "focus/demo-v2/", "poll_interval_seconds": 60,
                      "settle_delay_seconds": 120, "expected_drop_interval_seconds": 93600,
                      "strict_mode": True, "focus_version_declared": "1.4", "expected_dataset": None,
                      "enabled": mode != "paused", "auth_method": "server_environment"}
        if mode == "wrong-prefix":
            connection["prefix"] = "focus/daily-v1/"
        if mode == "unbound-profile":
            del connection["auth_method"]
        source = {"name": "Garage FOCUS demo", "connector": "s3",
                  "status": "paused" if mode == "paused" else "active", "connection": connection}
        sources = [source]
        if mode == "missing":
            sources.clear()
        elif mode == "duplicate":
            sources.append(source)
        finish(json.dumps({"success": True, "data": {"sources": sources, "next_after": None}}))
    mode = os.environ.get("FAKE_HEALTH", "ok")
    if mode == "network":
        finish("network unavailable", 22)
    if mode == "malformed":
        finish("not-json")
    body = {"status": "error" if mode == "status" else "ok",
            "git_sha": "11111111" if mode == "revision" else "abcdef12"}
    if mode == "full":
        body["git_sha"] = os.environ["COSTTORCH_GIT_SHA"]
    if mode == "wrong-full":
        body["git_sha"] = "abcdef12" + "0" * 32
    if mode == "missing-envelope":
        finish(json.dumps(body))
    finish(json.dumps({"success": mode != "unsuccessful",
                       "data": None if mode == "missing-data" else body}))
if args[:2] == ["config", "view"]:
    finish(os.environ.get("FAKE_NAMESPACE", "costtorch"))
if args[:2] == ["-n", "costtorch"]:
    args = args[2:]
if args[:2] == ["get", "deployment/costtorch"]:
    if "ingestion-protocol" in " ".join(args):
        finish(os.environ.get("FAKE_PROTOCOL", "delivery-v1"))
    if "access-mode" in " ".join(args):
        finish(os.environ.get("FAKE_ACCESS_MODE", "demo"))
    finish(state["image"])
if args[:2] == ["get", "cronjob/costtorch-seed-growth"]:
    if "name" in args:
        finish("cronjob.batch/costtorch-seed-growth" if state["legacy_exists"] else "")
    finish(json.dumps({"spec": {"suspend": state["suspend"],
        "schedule": state["schedule"], "timeZone": state["timeZone"], "jobTemplate": {
        "spec": {"template": {"spec": {"containers": [{
            "name": "seed-growth", "image": state["cron_image"]}]}}}}}}))
if args[:2] == ["patch", "cronjob/costtorch-seed-growth"]:
    patch = json.loads(args[args.index("-p") + 1])
    if not patch["spec"]["suspend"] and os.environ.get("FAKE_RESUME_IGNORED"):
        finish()
    state["suspend"] = patch["spec"]["suspend"]
    finish()
if args[:2] == ["get", "cronjob/costtorch-demo-publish-daily"]:
    if "name" in args:
        finish("cronjob.batch/costtorch-demo-publish-daily" if state["publisher_exists"] else "")
    finish(json.dumps({"spec": {"suspend": state["publisher_suspend"],
        "schedule": state["publisher_schedule"], "timeZone": state["publisher_timezone"],
        "concurrencyPolicy": "Forbid",
        "jobTemplate": {"spec": {"template": {"spec": {"containers": [{
            "name": "demo-publish-daily", "image": state["publisher_image"],
            "command": state["publisher_command"], "args": state["publisher_args"],
            "env": state["publisher_env"]}]}}}}}}))
if args[:2] == ["patch", "cronjob/costtorch-demo-publish-daily"]:
    patch = json.loads(args[args.index("-p") + 1])
    if not patch["spec"]["suspend"] and os.environ.get("FAKE_PUBLISHER_RESUME_IGNORED"):
        finish()
    state["publisher_suspend"] = patch["spec"]["suspend"]
    finish()
if args[:2] == ["get", "jobs"]:
    state["seed_polls"] += 1
    mode = os.environ.get("FAKE_SEEDS", "none")
    active = mode == "stuck" or (mode == "once" and state["seed_polls"] == 1)
    items = [{"metadata": {"name": "unrelated-job"}, "status": {"active": 1}}]
    if active:
        # Both explicit and scheduled jobs must drain, including pending pods.
        items += [{"metadata": {"name": "costtorch-seed"}, "status": {"active": 1}},
                  {"metadata": {"name": "costtorch-seed-growth-123"}, "status": {}}]
    else:
        items += [{"metadata": {"name": "costtorch-seed-growth-122"}, "status": {
            "conditions": [{"type": "Complete", "status": "True"}]}}]
    if mode.startswith("renamed-"):
        job = {"metadata": {"name": "legacy-reconcile-manual"}, "status": {}}
        if mode == "renamed-label":
            job["metadata"]["labels"] = {"app.kubernetes.io/name": "costtorch", "app.kubernetes.io/component": "seed-growth"}
        elif mode == "renamed-owner":
            job["metadata"]["ownerReferences"] = [{"kind": "CronJob", "name": "costtorch-seed-growth"}]
        elif mode == "renamed-container":
            job["spec"] = {"template": {"spec": {"containers": [{"name": "seed-growth"}]}}}
        items.append(job)
    publisher_mode = os.environ.get("FAKE_PUBLISHER_JOBS", "none")
    if publisher_mode == "stuck" or (publisher_mode == "once" and state["seed_polls"] == 1):
        items += [{"metadata": {"name": "costtorch-demo-publish-daily-123"}, "status": {}}]
    if publisher_mode == "renamed-stuck":
        items += [{"metadata": {"name": "daily-retry"}, "status": {}, "spec": {
            "template": {"metadata": {"labels": {"app.kubernetes.io/name": "costtorch",
                "app.kubernetes.io/component": "demo-publish-daily"}}}}}]
    finish(json.dumps({"items": items}))
if args[:2] == ["delete", "job"]:
    finish()
if args[:2] == ["delete", "cronjob/costtorch-seed-growth"]:
    if os.environ.get("FAKE_LEGACY_DELETE_FAILED"):
        finish("retirement denied", 1)
    if not os.environ.get("FAKE_LEGACY_DELETE_IGNORED"):
        state["legacy_exists"] = False
    finish()
if args[:2] == ["apply", "-f"]:
    if "name: costtorch-demo-publish-daily" in stdin:
        assert os.environ["COSTTORCH_DEMO_START_AT"] in stdin and "--recover-gap" not in stdin
        state["publisher_exists"] = True
        state["publisher_suspend"] = "suspend: true" in stdin
        state["publisher_image"] = os.environ["COSTTORCH_IMAGE"] if os.environ["COSTTORCH_IMAGE"] in stdin else "wrong"
        state["publisher_schedule"] = json.loads(re.search(r'^  schedule: (.+)$', stdin, re.M)[1])
        state["publisher_timezone"] = json.loads(re.search(r'^  timeZone: (.+)$', stdin, re.M)[1])
        state["publisher_command"] = publisher_command
        state["publisher_args"] = publisher_args
        state["publisher_env"] = publisher_env
        if os.environ.get("FAKE_PUBLISHER_SCHEDULE_MISMATCH"):
            state["publisher_schedule"] = "47 0 * * *"
        if os.environ.get("FAKE_PUBLISHER_MISSING_STAGGERED"):
            state["publisher_args"] = publisher_args[:-1]
        if os.environ.get("FAKE_PUBLISHER_TIMEZONE_MISMATCH"):
            state["publisher_timezone"] = "Europe/Berlin"
        if os.environ.get("FAKE_PUBLISHER_IMAGE_MISMATCH"):
            state["publisher_image"] = "wrong"
        finish()
    if "kind: CronJob" in stdin:
        state["suspend"] = "suspend: true" in stdin
        state["cron_image"] = os.environ["COSTTORCH_IMAGE"] if os.environ["COSTTORCH_IMAGE"] in stdin else "wrong"
        state["schedule"] = json.loads(re.search(r'^  schedule: (.+)$', stdin, re.M)[1])
        state["timeZone"] = json.loads(re.search(r'^  timeZone: (.+)$', stdin, re.M)[1])
        if os.environ.get("FAKE_SCHEDULE_MISMATCH"):
            state["schedule"] = "* * * * *"
        if os.environ.get("FAKE_TIMEZONE_MISMATCH"):
            state["timeZone"] = "Europe/Berlin"
        if os.environ.get("FAKE_CRON_MISMATCH"):
            state["cron_image"] = "wrong"
    finish()
if args[:3] == ["get", "job", "costtorch-migrate"]:
    failed = bool(os.environ.get("FAKE_MIGRATION_FAILED"))
    wants_failed = '=="Failed"' in " ".join(args)
    finish("True" if failed == wants_failed else "")
if args[:2] == ["logs", "job/costtorch-migrate"]:
    finish("migration diagnostic")
if args[:2] == ["patch", "deployment/costtorch"]:
    patch = json.loads(args[args.index("-p") + 1])
    container = patch["spec"]["template"]["spec"]["containers"][0]
    state["image"] = container["image"]
    state["access_mode"] = container["env"][0]["value"]
    state["ready_path"] = container["readinessProbe"]["httpGet"]["path"]
    state["live_path"] = container["livenessProbe"]["httpGet"]["path"]
    finish()
if args[:3] == ["set", "image", "deployment/costtorch"]:
    state["image"] = args[3].split("=", 1)[1]
    finish()
if args[:3] == ["rollout", "status", "deployment/costtorch"]:
    finish(code=1 if os.environ.get("FAKE_ROLLOUT_FAILED") else 0)
if args[:2] == ["get", "pods"]:
    image = "wrong" if os.environ.get("FAKE_POD_MISMATCH") else state["image"]
    mode = state.get("access_mode", "demo")
    env = [{"name": "COSTTORCH_ACCESS_MODE", "value": mode}]
    if not os.environ.get("FAKE_NO_GARAGE_READER"):
        env += reader_env
    if mode == "public_read":
        env += [{"name": name, "valueFrom": {"secretKeyRef": {"name": "costtorch-access", "key": name}}}
                for name in ("COSTTORCH_READER_KEY", "COSTTORCH_WRITER_KEY")]
    finish(json.dumps({"items": [{"metadata": {}, "spec": {"containers": [
        {"name": "costtorch", "image": image, "env": env,
         "readinessProbe": {"httpGet": {"path": state.get("ready_path", "/api/v1/ready")}},
         "livenessProbe": {"httpGet": {"path": state.get("live_path", "/api/v1/live")}}}]},
         "status": {"containerStatuses": [
        {"name": "costtorch", "ready": True}]}}]}))
finish("Unexpected mocked invocation: " + " ".join(args), 91)
'''


class DeployDemoTests(unittest.TestCase):
    initial_state = {
        "image": "registry.example.test:5000/org/demo:11111111",
        "suspend": False, "cron_image": "old", "seed_polls": 0,
        "schedule": "old", "timeZone": "old",
    }

    def test_retires_legacy_after_drain_without_recreating_or_resuming_it(self):
        result = self.run_deploy(FAKE_PUBLISHER="1", FAKE_SEEDS="once")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(self.state()["legacy_exists"])
        retirement = next(call for call in self.calls if call["args"][2:4] == ["delete", "cronjob/costtorch-seed-growth"])
        self.assertIn("--cascade=orphan", retirement["args"])
        self.assertIn("--timeout=60s", retirement["args"])
        retirement_index = self.calls.index(retirement)
        polls = [i for i, call in enumerate(self.calls) if call["args"][2:4] == ["get", "jobs"]]
        self.assertGreaterEqual(len(polls), 2)
        self.assertGreater(retirement_index, polls[-1])
        self.assertFalse(any("name: costtorch-seed-growth" in call["stdin"] for call in self.calls))
        legacy_patches = [call for call in self.calls if call["args"][2:4] == ["patch", "cronjob/costtorch-seed-growth"]]
        self.assertTrue(all('"suspend":false' not in call["args"][-1] for call in legacy_patches))
        self.assertFalse(self.state()["publisher_suspend"])

    def test_legacy_retirement_failure_prevents_migration_and_publisher_resume(self):
        for fault in ("FAKE_LEGACY_DELETE_FAILED", "FAKE_LEGACY_DELETE_IGNORED"):
            with self.subTest(fault=fault):
                result = self.run_deploy(FAKE_PUBLISHER="1", **{fault: "1"})
                self.assertNotEqual(result.returncode, 0)
                self.assertTrue(self.state()["legacy_exists"])
                self.assertTrue(self.state()["suspend"])
                self.assertTrue(self.state()["publisher_suspend"])
                self.assertFalse(any("costtorch-migrate" in call["args"] for call in self.calls))

    def test_missing_publisher_is_created_without_recreating_legacy_cron(self):
        result = self.run_deploy(FAKE_NO_CRON="1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(self.state()["legacy_exists"])
        self.assertTrue(self.state()["publisher_exists"])
        self.assertFalse(self.state()["publisher_suspend"])
        self.assertFalse(any("name: costtorch-seed-growth" in call["stdin"] for call in self.calls))

    def test_matching_image_with_legacy_cron_still_requires_retirement(self):
        self.already_deployed(legacy_exists=True)
        result = self.run_deploy(FAKE_PUBLISHER="1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("Already deployed", result.stdout)
        self.assertFalse(self.state()["legacy_exists"])

    def test_retired_cron_does_not_allow_noop_while_manual_legacy_job_is_unfinished(self):
        self.already_deployed(legacy_exists=False)
        result = self.run_deploy(FAKE_PUBLISHER="1", FAKE_SEEDS="renamed-container")
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("Already deployed", result.stdout)
        self.assertFalse(any("costtorch-migrate" in call["args"] for call in self.calls))
        self.assertTrue(self.state()["publisher_suspend"])

    def test_manual_legacy_jobs_drain_by_label_owner_or_cloned_container(self):
        for mode in ("renamed-label", "renamed-owner", "renamed-container"):
            with self.subTest(mode=mode):
                result = self.run_deploy(FAKE_PUBLISHER="1", FAKE_SEEDS=mode)
                self.assertNotEqual(result.returncode, 0)
                self.assertTrue(self.state()["legacy_exists"])
                self.assertFalse(any("delete" in call["args"] or call["stdin"] for call in self.calls))
    def already_deployed(self, **changes):
        self.initial_state = {
            "image": IMAGE, "suspend": False, "cron_image": IMAGE,
            "schedule": "17 0,8,16 * * *", "timeZone": "Etc/UTC", "seed_polls": 0,
            "publisher_image": IMAGE, "publisher_suspend": False,
            "publisher_schedule": "47 0,1,2,6,12,18 * * *", "publisher_timezone": "Etc/UTC",
            "legacy_exists": False, "publisher_exists": True,
        } | changes

    def test_current_healthy_revision_is_verified_without_mutations(self):
        self.already_deployed()
        result = self.run_deploy()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Already deployed", result.stdout)
        self.assertEqual(self.mutation_calls(), [])
        self.assertTrue(any(c["tool"] == "curl" for c in self.calls))
        self.assertTrue(any("pods" in c["args"] for c in self.calls))
        self.assertIn("Verified active Garage FOCUS demo ingestion source", result.stdout)
        self.assertTrue(any("cronjob/costtorch-demo-publish-daily" in c["args"] for c in self.calls))

    def test_current_revision_reports_missing_or_ambiguous_source_without_mutation(self):
        for mode in ("missing", "duplicate"):
            with self.subTest(mode=mode):
                self.already_deployed()
                result = self.run_deploy(FAKE_GARAGE_SOURCE=mode)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("Garage FOCUS demo ingestion source is missing, paused, or differs", result.stderr)
                self.assertEqual(self.mutation_calls(), [])

    def test_rollout_does_not_resume_publisher_for_an_inactive_or_drifted_source(self):
        for mode in ("paused", "wrong-prefix", "unbound-profile"):
            with self.subTest(mode=mode):
                self.already_deployed(image="registry.example.test:5000/org/demo:11111111")
                result = self.run_deploy(FAKE_GARAGE_SOURCE=mode)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("Garage FOCUS demo ingestion source is missing, paused, or differs", result.stderr)
                self.assertTrue(self.state()["publisher_suspend"])
                self.assertFalse(any("kind: CronJob" in call["stdin"] for call in self.calls))

    def test_rollout_requires_expected_reader_references(self):
        result = self.run_deploy(FAKE_PUBLISHER="1", FAKE_NO_GARAGE_READER="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("CostTorch pod Garage reader references differ", result.stderr)
        self.assertTrue(self.state()["publisher_suspend"])
        self.assertNotIn("source_checks", self.state())

    def test_current_revision_retries_transient_inventory_error_without_mutation(self):
        self.already_deployed()
        result = self.run_deploy(FAKE_GARAGE_SOURCE="transient")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Verified active Garage FOCUS demo ingestion source", result.stdout)
        self.assertEqual(self.state()["source_checks"], 2)
        self.assertEqual(self.mutation_calls(), [])

    def test_unavailable_inventory_warns_without_disrupting_current_publisher(self):
        self.already_deployed()
        result = self.run_deploy(FAKE_GARAGE_SOURCE="network")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Public ingestion inventory unavailable after three attempts", result.stderr)
        self.assertEqual(self.state()["source_checks"], 3)
        self.assertEqual(self.mutation_calls(), [])

    def test_malformed_inventory_warns_and_resumes_existing_publisher_after_rollout(self):
        result = self.run_deploy(FAKE_PUBLISHER="1", FAKE_GARAGE_SOURCE="malformed")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Public ingestion inventory unavailable after three attempts", result.stderr)
        self.assertEqual(self.state()["source_checks"], 3)
        self.assertFalse(self.state()["publisher_suspend"])

    def test_first_publisher_requires_source_verification(self):
        result = self.run_deploy(FAKE_NO_CRON="1", FAKE_GARAGE_SOURCE="network")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("verify the source before scheduling the first publisher", result.stderr)
        self.assertEqual(self.state()["source_checks"], 3)
        self.assertFalse(self.state()["publisher_exists"])

    def test_publisher_tracks_verified_image_and_drains_active_jobs(self):
        result = self.run_deploy(FAKE_PUBLISHER="1", FAKE_PUBLISHER_JOBS="once")
        self.assertEqual(result.returncode, 0, result.stderr)
        state = self.state()
        self.assertEqual(state["publisher_image"], IMAGE)
        self.assertEqual(state["publisher_schedule"], "47 0,1,2,6,12,18 * * *")
        self.assertEqual(state["publisher_timezone"], "Etc/UTC")
        self.assertFalse(state["publisher_suspend"])
        self.assertGreaterEqual(state["seed_polls"], 2)
        patches = [call for call in self.calls if call["args"][2:4] ==
                   ["patch", "cronjob/costtorch-demo-publish-daily"]]
        self.assertIn('"suspend":true', patches[0]["args"][-1])
        self.assertIn('"suspend":false', patches[-1]["args"][-1])

    def test_publisher_drift_requires_delivery(self):
        self.already_deployed(publisher_image="old")
        result = self.run_deploy(FAKE_PUBLISHER="1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("Already deployed", result.stdout)
        self.assertEqual(self.state()["publisher_image"], IMAGE)
        self.assertTrue(self.mutation_calls())
        self.assertFalse(self.state()["publisher_suspend"])

    def test_publisher_command_arguments_and_credentials_drift_requires_delivery(self):
        for change in (
            {"publisher_command": ["costtorch", "demo-data", "reconcile"]},
            {"publisher_args": ["--bucket", "wrong-bucket"]},
            {"publisher_env": [{"name": "COSTTORCH_S3_CONNECTION_PROFILES", "value": "wrong"}]},
        ):
            with self.subTest(change=change):
                self.already_deployed(**change)
                result = self.run_deploy(FAKE_PUBLISHER="1")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertNotIn("Already deployed", result.stdout)
                state = self.state()
                self.assertEqual(state["publisher_command"], ["/bin/sh", "/usr/local/bin/costtorch-publish-demo-daily"])
                self.assertIn("costtorch-demo-focus", state["publisher_args"])
                self.assertTrue(all("valueFrom" in item for item in state["publisher_env"]))

    def test_migration_failure_keeps_legacy_retired_and_publisher_suspended(self):
        result = self.run_deploy(FAKE_PUBLISHER="1", FAKE_MIGRATION_FAILED="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(self.state()["legacy_exists"])
        self.assertTrue(self.state()["publisher_suspend"])

    def test_unfinished_publisher_blocks_migration(self):
        result = self.run_deploy(FAKE_PUBLISHER="1", FAKE_PUBLISHER_JOBS="stuck")
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue(self.state()["publisher_suspend"])
        self.assertFalse(any("costtorch-migrate" in call["args"] for call in self.calls))

    def test_renamed_manual_publisher_blocks_migration(self):
        result = self.run_deploy(FAKE_PUBLISHER="1", FAKE_PUBLISHER_JOBS="renamed-stuck")
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue(self.state()["publisher_suspend"])
        self.assertFalse(any("costtorch-migrate" in call["args"] for call in self.calls))

    def test_publisher_resume_schedule_and_staggered_flag_are_verified(self):
        for fault in ("FAKE_PUBLISHER_RESUME_IGNORED", "FAKE_PUBLISHER_SCHEDULE_MISMATCH",
                      "FAKE_PUBLISHER_MISSING_STAGGERED"):
            with self.subTest(fault=fault):
                result = self.run_deploy(FAKE_PUBLISHER="1", **{fault: "1"})
                self.assertNotEqual(result.returncode, 0)
                self.assertTrue(self.state()["publisher_suspend"])
                self.assertFalse(self.state()["legacy_exists"])

    def test_current_public_read_revision_is_a_noop(self):
        self.already_deployed(access_mode="public_read")
        result = self.run_deploy(FAKE_ACCESS_MODE="public_read")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Already deployed", result.stdout)
        self.assertEqual(self.mutation_calls(), [])

    def test_current_revision_with_drift_is_not_a_noop(self):
        for change in (
            {"publisher_suspend": True},
            {"publisher_schedule": "* * * * *"}, {"publisher_timezone": "Europe/Berlin"},
            {"access_mode": "private"}, {"ready_path": "/wrong"},
        ):
            with self.subTest(change=change):
                self.already_deployed(**change)
                result = self.run_deploy()
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertNotIn("Already deployed", result.stdout)
                self.assertTrue(self.mutation_calls())
                self.assertFalse(self.state()["publisher_suspend"])

    def test_current_revision_still_requires_healthy_public_endpoint_and_pods(self):
        for change in ({"FAKE_HEALTH": "revision"}, {"FAKE_POD_MISMATCH": "1"}):
            with self.subTest(change=change):
                self.already_deployed()
                result = self.run_deploy(**change)
                self.assertNotEqual(result.returncode, 0)
                self.assertNotIn("Already deployed", result.stdout)
                self.assertTrue(self.state()["publisher_suspend"])


    def test_public_read_uses_preprovisioned_secret_references(self):
        result = self.run_deploy(FAKE_ACCESS_MODE="public_read")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.state()["access_mode"], "public_read")
        patch = next(json.loads(c["args"][c["args"].index("-p")+1]) for c in self.calls if "deployment/costtorch" in c["args"] and "patch" in c["args"])
        env = patch["spec"]["template"]["spec"]["containers"][0]["env"]
        for name in ["COSTTORCH_READER_KEY", "COSTTORCH_WRITER_KEY"]:
            self.assertEqual(next(v for v in env if v["name"] == name)["valueFrom"]["secretKeyRef"], {"name":"costtorch-access","key":name})

    @classmethod
    def setUpClass(cls):
        temp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(temp.cleanup)
        cls.tools = Path(temp.name)
        for tool in ("kubectl", "curl"):
            path = cls.tools / tool
            path.write_text(FAKE_COMMAND)
            path.chmod(0o755)
        # Unsetting Bash's special SECONDS variable disconnects it from wall
        # time. Each poll then advances the deployment clock by its own delay.
        (cls.tools / "clock.sh").write_text(
            'unset SECONDS\nSECONDS=0\nsleep() { SECONDS=$((SECONDS + $1)); }\n'
        )

    def run_deploy(self, **changes):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.directory = Path(temp.name)
        (self.directory / "state.json").write_text(json.dumps(self.initial_state))
        env = os.environ.copy()
        env.update({
            "PATH": f"{self.tools}:{env['PATH']}",
            "BASH_ENV": str(self.tools / "clock.sh"),
            "FAKE_ROOT": str(self.directory),
            "COSTTORCH_IMAGE": IMAGE,
            "COSTTORCH_IMAGE_REPOSITORY": "registry.example.test:5000/org/demo",
            "COSTTORCH_PUBLIC_URL": "https://cost.example.test:8443",
            "COSTTORCH_KUBE_CONTEXT": "demo-cluster",
            "COSTTORCH_DEMO_START_AT": "2026-01-01T00:00:00Z",
            "COSTTORCH_GIT_SHA": SHA,
            "COSTTORCH_MAIN_SHA": SHA,
            "COSTTORCH_SEED_WAIT_SECONDS": "3",
            "COSTTORCH_HEALTH_ATTEMPTS": "2",
        })
        env.update(changes)
        # Deployment deadlines use the fake clock. This watchdog also allows
        # time for the fake kubectl processes to start on a busy runner.
        self.result = subprocess.run(
            ["bash", str(SCRIPT)], env=env, capture_output=True, text=True, timeout=60
        )
        calls = self.directory / "calls.jsonl"
        self.calls = [json.loads(line) for line in calls.read_text().splitlines()] if calls.exists() else []
        return self.result

    def state(self):
        return json.loads((self.directory / "state.json").read_text())

    def mutation_calls(self):
        return [call for call in self.calls if any(
            value in call["args"] for value in ("patch", "apply", "delete", "set")
        )]

    def test_stale_commit_exits_successfully_without_touching_cluster(self):
        result = self.run_deploy(COSTTORCH_MAIN_SHA="1" * 40)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Skipping", result.stdout)
        self.assertEqual(self.calls, [])

    def test_sha256_revision_is_accepted_and_verified_in_full(self):
        revision = SHA + "3" * 24
        result = self.run_deploy(COSTTORCH_GIT_SHA=revision, COSTTORCH_MAIN_SHA=revision,
                                 FAKE_HEALTH="full")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_invalid_revision_or_image_is_rejected_before_cluster_access(self):
        for change in ({"COSTTORCH_GIT_SHA": "invalid"}, {"COSTTORCH_GIT_SHA": SHA + "0"}, {"COSTTORCH_IMAGE": IMAGE + "-wrong"},
                       {"COSTTORCH_MAIN_SHA": ""}, {"COSTTORCH_IMAGE_REPOSITORY": "other.example.test/org/demo"},
                       {"COSTTORCH_KUBE_CONTEXT": ""}, {"COSTTORCH_DEMO_START_AT": "invalid"},
                       {"COSTTORCH_PUBLIC_URL": "http://cost.example.test"},
                       {"COSTTORCH_PUBLIC_URL": "https://user:pass@cost.example.test"}):
            with self.subTest(change=change):
                result = self.run_deploy(**change)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(self.calls, [])

    def test_wrong_namespace_or_protocol_rejects_without_mutation(self):
        for change in ({"FAKE_NAMESPACE": "other"}, {"FAKE_PROTOCOL": "legacy"}, {"FAKE_ACCESS_MODE": ""}):
            with self.subTest(change=change):
                result = self.run_deploy(**change)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(self.mutation_calls(), [])

    def test_success_pins_api_and_publisher_and_resumes_only_after_verification(self):
        result = self.run_deploy(FAKE_SEEDS="once", FAKE_HEALTH="full")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        state = self.state()
        self.assertEqual(state["image"], IMAGE)
        self.assertEqual(state["publisher_image"], IMAGE)
        self.assertEqual(state["publisher_schedule"], "47 0,1,2,6,12,18 * * *")
        self.assertEqual(state["publisher_timezone"], "Etc/UTC")
        self.assertFalse(state["publisher_suspend"])
        self.assertFalse(state["legacy_exists"])
        self.assertGreaterEqual(state["seed_polls"], 2)
        mutations = self.mutation_calls()
        self.assertEqual(mutations[0]["args"][2:4], ["patch", "cronjob/costtorch-seed-growth"])
        self.assertIn('"suspend":true', mutations[0]["args"][-1])
        self.assertIn('"suspend":false', mutations[-1]["args"][-1])
        manifests = [call["stdin"] for call in mutations if call["stdin"]]
        self.assertEqual(len(manifests), 2)
        self.assertTrue(all(re.search(r"(?m)^\s+image: " + re.escape(IMAGE) + r"$", value) for value in manifests))
        self.assertFalse(any(re.search(r"(?m)^\s+image: .*:latest\s*$", value) for value in manifests))
        self.assertIn("suspend: true", manifests[1])
        health_index = next(i for i, call in enumerate(self.calls) if call["tool"] == "curl")
        source_index = next(i for i, call in enumerate(self.calls)
                            if call["tool"] == "curl" and "/ingestion/sources?" in call["args"][-1])
        cron_index = next(i for i, call in enumerate(self.calls) if "kind: CronJob" in call["stdin"])
        self.assertLess(health_index, source_index)
        self.assertLess(source_index, cron_index)
        deletes = [call for call in mutations if "delete" in call["args"]]
        self.assertTrue(all("costtorch-migrate" in call["args"] or "cronjob/costtorch-seed-growth" in call["args"] for call in deletes))

    def test_success_activates_explicit_demo_access_and_independent_probes(self):
        result = self.run_deploy()
        self.assertEqual(result.returncode, 0, result.stderr)
        state = self.state()
        self.assertEqual(state.get("access_mode"), "demo")
        self.assertEqual(state.get("ready_path"), "/api/v1/ready")
        self.assertEqual(state.get("live_path"), "/api/v1/live")

    def test_unfinished_seed_jobs_block_migration_and_remain_suspended(self):
        result = self.run_deploy(FAKE_SEEDS="stuck")
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue(self.state()["suspend"])
        self.assertFalse(any(call["stdin"] for call in self.calls))
        self.assertIn("costtorch-seed", result.stderr)

    def test_migration_failure_does_not_roll_out_or_resume(self):
        result = self.run_deploy(FAKE_MIGRATION_FAILED="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(self.state()["legacy_exists"])
        self.assertFalse(any("set" in call["args"] or "deployment/costtorch" in call["args"] and "patch" in call["args"] for call in self.calls))

    def test_rollout_failure_never_rolls_back_or_resumes(self):
        result = self.run_deploy(FAKE_ROLLOUT_FAILED="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(self.state()["legacy_exists"])
        self.assertEqual(self.state()["image"], IMAGE)
        self.assertIn("recovery", result.stderr)

    def test_pod_image_mismatch_blocks_cron_update(self):
        result = self.run_deploy(FAKE_POD_MISMATCH="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(self.state()["legacy_exists"])
        self.assertFalse(any("kind: CronJob" in call["stdin"] for call in self.calls))

    def test_unhealthy_public_endpoint_leaves_writer_suspended(self):
        for mode in ("revision", "wrong-full", "status", "network", "malformed", "unsuccessful",
                     "missing-envelope", "missing-data"):
            with self.subTest(mode=mode):
                result = self.run_deploy(FAKE_HEALTH=mode)
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(self.state()["legacy_exists"])
                self.assertEqual(self.state()["image"], IMAGE)
                self.assertFalse(any("kind: CronJob" in call["stdin"] for call in self.calls))

    def test_publisher_image_verification_failure_leaves_writer_suspended(self):
        result = self.run_deploy(FAKE_PUBLISHER_IMAGE_MISMATCH="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue(self.state()["publisher_suspend"])

    def test_unconfirmed_resume_is_reported_as_failure(self):
        result = self.run_deploy(FAKE_PUBLISHER_RESUME_IGNORED="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue(self.state()["publisher_suspend"])

    def test_schedule_or_timezone_mismatch_prevents_resume(self):
        for change in ({"FAKE_PUBLISHER_SCHEDULE_MISMATCH": "1"}, {"FAKE_PUBLISHER_TIMEZONE_MISMATCH": "1"}):
            with self.subTest(change=change):
                result = self.run_deploy(**change)
                self.assertNotEqual(result.returncode, 0)
                self.assertTrue(self.state()["publisher_suspend"])


if __name__ == "__main__":
    unittest.main()
