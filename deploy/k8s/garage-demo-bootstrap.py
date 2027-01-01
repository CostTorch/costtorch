#!/usr/bin/env python3
"""Import preprovisioned demo keys and verify their exact private-bucket scope.

Specify the verified Kubernetes context and API server after applying garage-demo.yaml. The
operator provisions costtorch-garage-rpc (RPC_SECRET), costtorch-garage-reader and
costtorch-garage-writer (AWS_ACCESS_KEY_ID/AWS_SECRET_ACCESS_KEY) out of band.
Use independent random keys; preserve those Secrets on subsequent runs.

This helper never generates or prints credentials. It reads Secrets into memory
and passes ImportKey JSON through stdin, never command arguments. Existing
credentials, bucket ownership and permissions must match before any changes.
It neither rotates keys nor downgrades/revokes unexpected existing permissions.
The StatefulSet and retained volume are not modified by bootstrap.
"""

import argparse
import base64
import binascii
import hmac
import json
import subprocess
import sys
from urllib.parse import urlparse


IMAGE = "dxflrs/garage@sha256:9c96caa2612d3411acc5b0e6701fb238dbfba33e533a6d7d3d811a4b12d0d020"
NAMESPACE = "costtorch"
BUCKET = "costtorch-demo-focus"
POD = "costtorch-garage-0"
PVC = "garage-data-costtorch-garage-0"
KEYS = (
    ("costtorch-garage-reader", "costtorch-demo-reader", {"read": True, "write": False, "owner": False}),
    ("costtorch-garage-writer", "costtorch-demo-writer", {"read": True, "write": True, "owner": False}),
)


class BootstrapError(Exception):
    """A fixed operator-facing message with no command output or credentials."""


class Kubectl:
    def __init__(self, context, server):
        self.context = context
        self.server = server

    def _json(self, args, body=None):
        try:
            result = subprocess.run(
                ["kubectl", f"--context={self.context}", "-n", NAMESPACE, *args],
                input=json.dumps(body) if body is not None else None,
                capture_output=True, text=True, timeout=60, check=False,
            )
            if result.returncode != 0:
                raise BootstrapError("Kubernetes or Garage operation failed; inspect the operator context safely")
            return json.loads(result.stdout)
        except (OSError, subprocess.TimeoutExpired, json.JSONDecodeError) as error:
            raise BootstrapError("Kubernetes or Garage response was unavailable or invalid") from error

    def kube(self, args):
        return self._json([*args, "-o", "json"])

    def garage(self, operation, body=None):
        args = ["exec", "-i", POD, "--", "/garage", "json-api", operation]
        if body is not None:
            args.append("-")
        return self._json(args, body)

    def verify_target(self):
        if not self.context or urlparse(self.server).scheme != "https" or not urlparse(self.server).hostname:
            raise BootstrapError("Specify a context and the expected HTTPS Kubernetes API server")
        config = self.kube(["config", "view", "--minify"])
        clusters = config.get("clusters", [])
        cluster = clusters[0].get("cluster", {}) if len(clusters) == 1 else {}
        if (config.get("current-context") != self.context or cluster.get("server") != self.server
                or cluster.get("insecure-skip-tls-verify")):
            raise BootstrapError("Kubernetes context or API server verification failed")


def credentials(secret):
    try:
        access = base64.b64decode(secret["data"]["AWS_ACCESS_KEY_ID"], validate=True).decode()
        key = base64.b64decode(secret["data"]["AWS_SECRET_ACCESS_KEY"], validate=True).decode()
    except (KeyError, ValueError, UnicodeDecodeError, binascii.Error) as error:
        raise BootstrapError("Preprovisioned Garage credential Secret is invalid") from error
    # Garage 2.3+ accepts these general printable formats; no whitespace/control.
    if (len(access) < 8 or not all(c.isascii() and (c.isalnum() or c in "-_.") for c in access)
            or len(key) < 16 or not all(33 <= ord(c) <= 126 for c in key)):
        raise BootstrapError("Preprovisioned Garage credential format is invalid")
    return access, key


def check_key(info, access, secret, name, bucket_id, permissions):
    if (info.get("accessKeyId") != access or info.get("name") != name
            or not hmac.compare_digest(info.get("secretAccessKey", ""), secret)
            or info.get("expired") or info.get("permissions", {}).get("createBucket")):
        raise BootstrapError("Existing Garage key differs from its preprovisioned credentials or scope")
    buckets = info.get("buckets", [])
    if any(b.get("id") != bucket_id or b.get("permissions") != permissions for b in buckets):
        raise BootstrapError("Existing Garage key permissions exceed the intended private demo scope")
    return bool(buckets)


def bootstrap(client):
    client.verify_target()
    stateful = client.kube(["get", "statefulset", "costtorch-garage"])
    containers = stateful.get("spec", {}).get("template", {}).get("spec", {}).get("containers", [])
    if (stateful.get("spec", {}).get("replicas") != 1
            or stateful.get("status", {}).get("readyReplicas") != 1
            or len(containers) != 1 or containers[0].get("image") != IMAGE):
        raise BootstrapError("Garage must be ready with the verified single-node image before bootstrap")
    pvc = client.kube(["get", "pvc", PVC])
    storage_class = pvc.get("spec", {}).get("storageClassName")
    if not storage_class or pvc.get("status", {}).get("phase") != "Bound":
        raise BootstrapError("Garage requires a bound demo volume with a storage class")
    storage = client.kube(["get", "storageclass", storage_class])
    if storage.get("reclaimPolicy") != "Retain":
        raise BootstrapError("Garage requires a retained demo volume before bootstrap")

    desired = [(name, *credentials(client.kube(["get", "secret", ref])), permissions)
               for ref, name, permissions in KEYS]
    if desired[0][1] == desired[1][1] or hmac.compare_digest(desired[0][2], desired[1][2]):
        raise BootstrapError("Garage reader and publisher must have independent credentials")
    bucket_matches = [b for b in client.garage("ListBuckets") if BUCKET in b.get("globalAliases", [])]
    if len(bucket_matches) > 1:
        raise BootstrapError("Garage demo bucket alias is ambiguous")
    bucket = client.garage("GetBucketInfo", {"id": bucket_matches[0]["id"]}) if bucket_matches else None
    bucket_id = bucket["id"] if bucket else None
    ids = {entry[1] for entry in desired}
    if bucket and (bucket.get("websiteAccess") or any(k.get("accessKeyId") not in ids for k in bucket.get("keys", []))):
        raise BootstrapError("Existing Garage demo bucket is public or shared with unexpected keys")

    existing = client.garage("ListKeys")
    plans = []
    # Validate all existing identity/privilege evidence before the first mutation.
    for name, access, secret, permissions in desired:
        matches = [k for k in existing if k.get("id") == access or k.get("name") == name]
        if len(matches) > 1 or (matches and matches[0].get("id") != access):
            raise BootstrapError("Existing Garage key name conflicts with the intended identity")
        granted = False
        if matches:
            info = client.garage("GetKeyInfo", {"id": access, "showSecretKey": True})
            granted = check_key(info, access, secret, name, bucket_id, permissions)
        plans.append((name, access, secret, permissions, bool(matches), granted))

    if bucket is None:
        bucket = client.garage("CreateBucket", {"globalAlias": BUCKET})
        bucket_id = bucket["id"]
    for name, access, secret, permissions, exists, granted in plans:
        if not exists:
            client.garage("ImportKey", {"name": name, "accessKeyId": access, "secretAccessKey": secret})
        if not granted:
            client.garage("AllowBucketKey", {"bucketId": bucket_id, "accessKeyId": access, "permissions": permissions})

    verified = client.garage("GetBucketInfo", {"id": bucket_id})
    if verified.get("websiteAccess") or {k.get("accessKeyId") for k in verified.get("keys", [])} != ids:
        raise BootstrapError("Garage demo bucket verification failed")
    for name, access, secret, permissions in desired:
        info = client.garage("GetKeyInfo", {"id": access, "showSecretKey": True})
        if not check_key(info, access, secret, name, bucket_id, permissions):
            raise BootstrapError("Garage demo permission verification failed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--context", required=True)
    parser.add_argument("--server", required=True, help="Expected Kubernetes API server URL")
    args = parser.parse_args()
    try:
        bootstrap(Kubectl(args.context, args.server))
    except BootstrapError as error:
        print(str(error), file=sys.stderr)
        return 1
    except (KeyError, TypeError, ValueError):
        print("Garage bootstrap received inconsistent metadata; no credentials are displayed", file=sys.stderr)
        return 1
    print("Garage demo private bucket and separate reader/publisher permissions verified")
    return 0


if __name__ == "__main__":
    sys.exit(main())
