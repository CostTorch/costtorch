"""Verify the demo storage and publisher boundary without infrastructure access."""

import base64
import importlib.util
import io
import json
from pathlib import Path
import subprocess
import unittest
from unittest import mock


ROOT = Path(__file__).resolve().parents[2]
ASSETS = ROOT / "deploy/k8s/garage-demo.yaml"
CRON = ROOT / "deploy/k8s/jobs/publish-daily-cronjob.yaml"
SCRIPT = ROOT / "deploy/k8s/garage-demo-bootstrap.py"
DIGEST = "sha256:9c96caa2612d3411acc5b0e6701fb238dbfba33e533a6d7d3d811a4b12d0d020"
READER = "GK" + "1" * 24
WRITER = "GK" + "2" * 24
SECRET = "sensitive-fixture-secret-do-not-print"


class GarageAssetTests(unittest.TestCase):
    def test_storage_is_retained_private_and_pinned(self):
        text = ASSETS.read_text()
        self.assertIn("dxflrs/garage@" + DIGEST, text)
        self.assertIn("storageClassName: retained-storage", text)
        self.assertIn("persistentVolumeClaimRetentionPolicy:", text)
        self.assertIn("whenDeleted: Retain", text)
        self.assertIn("whenScaled: Retain", text)
        self.assertIn('replication_factor = 1', text)
        self.assertIn('command: ["/garage", "server", "--single-node"]', text)
        self.assertIn("type: ClusterIP", text)
        self.assertNotIn("kind: Ingress", text)
        self.assertNotIn("NodePort", text)
        self.assertNotIn("hostNetwork: true", text)
        self.assertIn("no replica redundancy", text)
        self.assertIn("automountServiceAccountToken: false", text)
        self.assertIn("readOnlyRootFilesystem: true", text)
        self.assertIn("runAsNonRoot: true", text)
        self.assertIn("path: /health", text)

    def test_network_policy_exposes_only_s3_to_the_api_and_publisher(self):
        text = ASSETS.read_text().split("kind: NetworkPolicy", 1)[1]
        self.assertIn("app.kubernetes.io/component: api", text)
        self.assertIn("app.kubernetes.io/component: demo-publish-daily", text)
        self.assertIn("port: 3900", text)
        self.assertNotIn("port: 3901", text)
        self.assertNotIn("port: 3903", text)
        self.assertIn("egress: []", text)

    def test_profile_choices_are_nonsecret_and_separate(self):
        text = ASSETS.read_text()
        self.assertIn('"id": "garage-demo"', text)
        self.assertIn('"id": "garage-demo-writer"', text)
        self.assertIn('"endpoint": "http://costtorch-garage.costtorch.svc.cluster.local:3900"', text)
        self.assertIn('"allowed_buckets": ["costtorch-demo-focus"]', text)
        self.assertNotIn('"secret_access_key":', text)

    def test_daily_publisher_is_bounded_and_uses_only_writer_credentials(self):
        text = CRON.read_text()
        self.assertEqual(text.count("kind: CronJob"), 1)
        self.assertIn('schedule: "47 0,1,2,6,12,18 * * *"', text)
        self.assertIn('timeZone: "Etc/UTC"', text)
        self.assertIn("concurrencyPolicy: Forbid", text)
        self.assertIn("suspend: true", text)
        self.assertIn("backoffLimit: 2", text)
        self.assertIn("activeDeadlineSeconds: 1800", text)
        self.assertIn("--profile-id", text)
        self.assertIn("garage-demo-writer", text)
        self.assertIn("focus/demo-v2/", text)
        self.assertRegex(text, r'- "--days"\s+- "7"')
        self.assertRegex(text, r'- "--scale-bps"\s+- "10000"')
        self.assertRegex(text, r'- "--stream"\s+- "full"')
        self.assertRegex(text, r'- "--start-at"\s+- "SET_DEMO_START_AT"')
        self.assertRegex(text, r'- "--annual-run-rate"\s+- "2000000"')
        self.assertNotIn("--recover-gap", text)
        self.assertIn('"--staggered"', text)
        self.assertIn("costtorch-database-url", text)
        self.assertIn("costtorch-garage-writer", text)
        self.assertNotIn("costtorch-garage-reader", text)
        self.assertNotIn("costtorch-access", text)
        self.assertIn("automountServiceAccountToken: false", text)


class FakeGarage:
    def __init__(self, module):
        self.module = module
        self.calls = []
        self.keys = []
        self.bucket = None
        self.fail = None
        self.target_ok = True

    def verify_target(self):
        self.calls.append(("target", None))
        if not self.target_ok:
            raise self.module.BootstrapError("Kubernetes target verification failed")

    def kube(self, args):
        self.calls.append(("kube", args))
        if args[:2] == ["get", "statefulset"]:
            return {"spec": {"replicas": 1, "template": {"spec": {"containers": [
                {"image": self.module.IMAGE}]}}}, "status": {"readyReplicas": 1}}
        if args[:2] == ["get", "pvc"]:
            return {"spec": {"storageClassName": "retained-storage"}, "status": {"phase": "Bound"}}
        if args[:2] == ["get", "storageclass"]:
            return {"reclaimPolicy": "Retain"}
        if args[:2] == ["get", "secret"]:
            access = READER if args[2] == "costtorch-garage-reader" else WRITER
            secret = SECRET + ("-reader" if access == READER else "-writer")
            return {"data": {"AWS_ACCESS_KEY_ID": base64.b64encode(access.encode()).decode(),
                             "AWS_SECRET_ACCESS_KEY": base64.b64encode(secret.encode()).decode()}}
        raise AssertionError(args)

    def garage(self, operation, body=None):
        # Keep fixture secrets out of recorded invocation metadata too.
        body = json.loads(json.dumps(body)) if body is not None else None
        self.calls.append((operation, {k: v for k, v in (body or {}).items() if k != "secretAccessKey"}))
        if self.fail == operation:
            raise self.module.BootstrapError("Garage administration request failed")
        if operation == "ListKeys":
            return [{"id": k["accessKeyId"], "name": k["name"]} for k in self.keys]
        if operation == "GetKeyInfo":
            return next(k for k in self.keys if k["accessKeyId"] == body["id"])
        if operation == "ImportKey":
            key = body | {"permissions": {"createBucket": False}, "expired": False, "buckets": []}
            self.keys.append(key)
            return key
        if operation == "ListBuckets":
            return [] if self.bucket is None else [self.bucket]
        if operation == "GetBucketInfo":
            return self.bucket
        if operation == "CreateBucket":
            self.bucket = {"id": "bucket-fixture", "globalAliases": [body["globalAlias"]],
                           "websiteAccess": False, "keys": []}
            return self.bucket
        if operation == "AllowBucketKey":
            key = next(k for k in self.keys if k["accessKeyId"] == body["accessKeyId"])
            key["buckets"] = [{"id": body["bucketId"], "permissions": body["permissions"]}]
            self.bucket["keys"].append({"accessKeyId": body["accessKeyId"], "permissions": body["permissions"]})
            return self.bucket
        raise AssertionError(operation)


class BootstrapTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        spec = importlib.util.spec_from_file_location("garage_bootstrap", SCRIPT)
        cls.module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(cls.module)

    def setUp(self):
        self.client = FakeGarage(self.module)

    def test_imports_preprovisioned_keys_with_exact_bucket_permissions(self):
        self.module.bootstrap(self.client)
        grants = [body for operation, body in self.client.calls if operation == "AllowBucketKey"]
        self.assertEqual([g["permissions"] for g in grants], [
            {"read": True, "write": False, "owner": False},
            {"read": True, "write": True, "owner": False}])
        self.assertEqual([g["accessKeyId"] for g in grants], [READER, WRITER])
        self.assertNotIn(SECRET, json.dumps(self.client.calls))

    def test_repeat_bootstrap_preserves_existing_keys_and_bucket(self):
        self.module.bootstrap(self.client)
        self.client.calls.clear()
        self.module.bootstrap(self.client)
        self.assertFalse(any(op in {"ImportKey", "CreateBucket", "AllowBucketKey"}
                             for op, _ in self.client.calls))

    def test_conflicting_credentials_fail_before_mutation(self):
        self.module.bootstrap(self.client)
        self.client.keys[0]["secretAccessKey"] = "different-fixture-secret"
        self.client.calls.clear()
        with self.assertRaises(self.module.BootstrapError):
            self.module.bootstrap(self.client)
        self.assertFalse(any(op in {"ImportKey", "CreateBucket", "AllowBucketKey"}
                             for op, _ in self.client.calls))

    def test_wrong_target_fails_before_any_cluster_request(self):
        self.client.target_ok = False
        with self.assertRaises(self.module.BootstrapError):
            self.module.bootstrap(self.client)
        self.assertEqual(self.client.calls, [("target", None)])

    def test_existing_privilege_or_public_bucket_drift_is_not_silently_accepted(self):
        for drift in ("write", "owner", "website", "foreign"):
            with self.subTest(drift=drift):
                client = FakeGarage(self.module)
                self.module.bootstrap(client)
                if drift in {"write", "owner"}:
                    client.keys[0]["buckets"][0]["permissions"][drift] = True
                elif drift == "website":
                    client.bucket["websiteAccess"] = True
                else:
                    client.keys[0]["buckets"].append({"id": "other", "permissions": {"read": True}})
                client.calls.clear()
                with self.assertRaises(self.module.BootstrapError):
                    self.module.bootstrap(client)
                self.assertFalse(any(op in {"ImportKey", "CreateBucket", "AllowBucketKey"}
                                     for op, _ in client.calls))

    def test_secret_import_uses_stdin_and_failure_does_not_echo_server_output(self):
        failed = subprocess.CompletedProcess([], 1, stdout=SECRET, stderr=SECRET)
        with mock.patch.object(self.module.subprocess, "run", return_value=failed) as run:
            with self.assertRaises(self.module.BootstrapError) as error:
                self.module.Kubectl("demo", "https://api.example.test").garage("ImportKey", {"accessKeyId": READER, "secretAccessKey": SECRET})
        self.assertNotIn(SECRET, str(error.exception))
        self.assertNotIn(SECRET, json.dumps(run.call_args.args))
        self.assertIn(SECRET, run.call_args.kwargs["input"])
        self.assertTrue(run.call_args.kwargs["capture_output"])
        self.assertEqual(run.call_args.kwargs["timeout"], 60)

    def test_real_client_rejects_wrong_target_before_secret_access(self):
        server = "https://api.example.test"
        client = self.module.Kubectl("demo", server)
        for context, cluster in [
            ("other", {"server": server}),
            ("demo", {"server": "https://other.example.test"}),
            ("demo", {"server": server, "insecure-skip-tls-verify": True}),
        ]:
            config = {"current-context": context, "clusters": [{"cluster": cluster}]}
            with mock.patch.object(client, "kube", return_value=config) as kube:
                with self.assertRaises(self.module.BootstrapError):
                    self.module.bootstrap(client)
                kube.assert_called_once_with(["config", "view", "--minify"])

    def test_storage_class_must_retain_data_before_secret_access(self):
        original = self.client.kube

        def kube(args):
            if args[:2] == ["get", "storageclass"]:
                return {"reclaimPolicy": "Delete"}
            return original(args)

        with mock.patch.object(self.client, "kube", side_effect=kube):
            with self.assertRaises(self.module.BootstrapError):
                self.module.bootstrap(self.client)
        self.assertFalse(any(args and "secret" in args for _, args in self.client.calls))

    def test_cli_metadata_failure_is_redacted(self):
        output = io.StringIO()
        with mock.patch.object(self.module.sys, "argv", ["garage-demo-bootstrap.py", "--context", "demo", "--server", "https://api.example.test"]), \
                mock.patch.object(self.module.sys, "stderr", output), \
                mock.patch.object(self.module, "bootstrap", side_effect=ValueError(SECRET)):
            status = self.module.main()
        self.assertEqual(status, 1)
        self.assertNotIn(SECRET, output.getvalue())


if __name__ == "__main__":
    unittest.main()
