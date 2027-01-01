#!/usr/bin/env bash
# Optional synthetic-only deployment. See README.md for required inputs.
# Serialize invocations and read main immediately before invoking this script.
set -Eeuo pipefail

fail() { echo "$*" >&2; exit 1; }

[[ "${COSTTORCH_GIT_SHA:-}" =~ ^([0-9a-f]{40}|[0-9a-f]{64})$ ]] || fail "COSTTORCH_GIT_SHA must be a full commit SHA"
[[ "${COSTTORCH_MAIN_SHA:-}" =~ ^([0-9a-f]{40}|[0-9a-f]{64})$ ]] || fail "COSTTORCH_MAIN_SHA must be a full commit SHA"
short_sha=${COSTTORCH_GIT_SHA:0:8}
[[ "${COSTTORCH_IMAGE_REPOSITORY:-}" =~ ^[a-z0-9][a-z0-9.-]*(:[0-9]+)?(/[a-z0-9][a-z0-9._-]*)+$ ]] \
    || fail "Set COSTTORCH_IMAGE_REPOSITORY to a registry and repository without a tag"
[[ "${COSTTORCH_IMAGE:-}" == "${COSTTORCH_IMAGE_REPOSITORY}:${short_sha}" ]] \
    || fail "COSTTORCH_IMAGE must reference the target commit's immutable sha8 tag"
if [[ "$COSTTORCH_GIT_SHA" != "$COSTTORCH_MAIN_SHA" ]]; then
    echo "Skipping superseded commit ${COSTTORCH_GIT_SHA}; main is ${COSTTORCH_MAIN_SHA}"
    exit 0
fi

[[ "${COSTTORCH_PUBLIC_URL:-}" =~ ^https://[a-zA-Z0-9][a-zA-Z0-9.-]*(:[0-9]+)?$ ]] \
    || fail "Set COSTTORCH_PUBLIC_URL to an HTTPS origin without a trailing slash"
[[ -n "${COSTTORCH_KUBE_CONTEXT:-}" ]] || fail "Set COSTTORCH_KUBE_CONTEXT to the intended demo context"
python3 - "${COSTTORCH_DEMO_START_AT:-}" <<'PY' || fail "Set COSTTORCH_DEMO_START_AT to the UTC cutover (YYYY-MM-DDTHH:MM:SSZ)"
from datetime import datetime
import sys
try:
    datetime.strptime(sys.argv[1], "%Y-%m-%dT%H:%M:%SZ")
except ValueError:
    sys.exit(1)
PY

# Use this context for every operation, even if the user's current context changes.
kubectl() { command kubectl --context="$COSTTORCH_KUBE_CONTEXT" "$@"; }

# Allow a seed job its complete two-hour deadline plus termination time.
seed_wait=${COSTTORCH_SEED_WAIT_SECONDS:-7500}
migration_wait=${COSTTORCH_MIGRATION_WAIT_SECONDS:-180}
rollout_wait=${COSTTORCH_ROLLOUT_WAIT_SECONDS:-300}
health_attempts=${COSTTORCH_HEALTH_ATTEMPTS:-30}
for value in "$seed_wait" "$migration_wait" "$rollout_wait" "$health_attempts"; do
    [[ "$value" =~ ^[1-9][0-9]*$ ]] || fail "Deployment timeouts and attempts must be positive integers"
done

manifest_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
namespace=$(kubectl config view --minify -o jsonpath='{..namespace}')
[[ "$namespace" == costtorch ]] || fail "Refusing deployment outside the costtorch namespace"
protocol=$(kubectl -n costtorch get deployment/costtorch \
    -o jsonpath='{.metadata.annotations.costtorch/ingestion-protocol}')
[[ "$protocol" == delivery-v1 ]] \
    || fail "The controlled delivery-v1 ingestion cutover must be verified before automatic deployment"
access_mode=$(kubectl -n costtorch get deployment/costtorch \
    -o jsonpath='{.metadata.annotations.costtorch/access-mode}')
[[ "$access_mode" == demo || "$access_mode" == public_read ]] \
    || fail "Deployment access-mode annotation must be demo or public_read"

previous_image=$(kubectl -n costtorch get deployment/costtorch \
    -o jsonpath='{.spec.template.spec.containers[?(@.name=="costtorch")].image}')
cron_exists=$(kubectl -n costtorch get cronjob/costtorch-seed-growth --ignore-not-found -o name)
publisher_exists=$(kubectl -n costtorch get cronjob/costtorch-demo-publish-daily --ignore-not-found -o name)

verify_pods() {
    kubectl -n costtorch get pods \
    -l app.kubernetes.io/name=costtorch,app.kubernetes.io/component=api -o json \
    | python3 -c '
import json, sys
with open(sys.argv[3], encoding="utf-8") as patch:
    expected_reader = json.load(patch)["spec"]["template"]["spec"]["containers"][0]["env"]
reader_names = {item["name"] for item in expected_reader}
pods = [pod for pod in json.load(sys.stdin)["items"]
        if not pod.get("metadata", {}).get("deletionTimestamp")]
if not pods:
    sys.exit("No running CostTorch pods found")
for pod in pods:
    containers = [item for item in pod["spec"]["containers"] if item["name"] == "costtorch"]
    statuses = [item for item in pod.get("status", {}).get("containerStatuses", [])
                if item["name"] == "costtorch"]
    if (len(containers) != 1 or containers[0]["image"] != sys.argv[1]
            or len(statuses) != 1 or statuses[0].get("ready") is not True):
        sys.exit("CostTorch pod image/readiness does not match the target revision")
    container = containers[0]
    entries = container.get("env", [])
    env = {item["name"]: item for item in entries}
    if (env.get("COSTTORCH_ACCESS_MODE", {}).get("value") != sys.argv[2]
            or container.get("readinessProbe", {}).get("httpGet", {}).get("path") != "/api/v1/ready"
            or container.get("livenessProbe", {}).get("httpGet", {}).get("path") != "/api/v1/live"):
        sys.exit("CostTorch pod access mode/probes do not match serving configuration")
    reader = [item for item in entries if item["name"] in reader_names]
    if len(reader) != len(expected_reader) or any(item not in reader for item in expected_reader):
        sys.exit("CostTorch pod Garage reader references differ from garage-demo-api-patch.json")
    if sys.argv[2] == "public_read":
        for name in ("COSTTORCH_READER_KEY", "COSTTORCH_WRITER_KEY"):
            reference = env.get(name, {}).get("valueFrom", {}).get("secretKeyRef", {})
            if (reference.get("name") != "costtorch-access" or reference.get("key") != name
                    or reference.get("optional") is True):
                sys.exit("CostTorch pod credentials do not use the preprovisioned secret")
' "$COSTTORCH_IMAGE" "$access_mode" "$manifest_dir/garage-demo-api-patch.json"
}

public_health() {
    curl --fail --silent --show-error --connect-timeout 5 --max-time 10 \
        "$COSTTORCH_PUBLIC_URL/api/v1/health" | python3 -c '
import json, sys
try:
    body = json.load(sys.stdin)
except (ValueError, OSError):
    sys.exit(1)
data = body.get("data") if isinstance(body, dict) else None
sys.exit(0 if isinstance(data, dict) and body.get("success") is True
         and data.get("status") == "ok" and data.get("git_sha") in (sys.argv[1], sys.argv[1][:8]) else 1)
' "$COSTTORCH_GIT_SHA"
}

public_demo_source() {
    local inventory
    inventory=$(curl --fail --silent --show-error --connect-timeout 5 --max-time 10 \
        "$COSTTORCH_PUBLIC_URL/api/v1/ingestion/sources?limit=1000") || return 1
    python3 -c '
import json, sys
with open(sys.argv[1], encoding="utf-8") as config:
    expected = json.load(config)
try:
    body = json.load(sys.stdin)
except (ValueError, OSError):
    sys.exit(1)
data = body.get("data") if isinstance(body, dict) and body.get("success") is True else None
sources = data.get("sources") if isinstance(data, dict) else None
if not isinstance(sources, list) or any(not isinstance(source, dict)
        or not isinstance(source.get("name"), str) for source in sources):
    sys.exit(1)
matches = [source for source in sources if source["name"] == expected["name"]]
if not matches:
    sys.exit(2 if "next_after" in data and data["next_after"] is None else 1)
if len(matches) != 1:
    sys.exit(2)
source = matches[0]
connection = source.get("connection")
active = source.get("status") == "active" and source.get("connector") == expected["connector"]
expected_connection = expected["config"] | {"enabled": expected["enabled"], "auth_method": "server_environment"}
sys.exit(0 if active and isinstance(connection, dict)
         and all(key in connection and connection[key] == value
                 for key, value in expected_connection.items()) else 2)
' "$manifest_dir/garage-demo-source.json" <<< "$inventory"
}

# A valid inventory showing absence or drift is actionable. An unavailable
# read-only endpoint should not interrupt a publisher with verified pod wiring.
verify_demo_source() {
    local attempt status
    for attempt in 1 2 3; do
        if public_demo_source; then
            echo "Verified active Garage FOCUS demo ingestion source"
            return 0
        else
            status=$?
        fi
        if [[ "$status" == 2 ]]; then
            fail "Garage FOCUS demo ingestion source is missing, paused, or differs from garage-demo-source.json. Inspect the operator configuration."
        fi
        if [[ "$attempt" != 3 ]]; then sleep 2; fi
    done
    [[ -n "$publisher_exists" ]] || \
        fail "Public ingestion inventory unavailable after three attempts. Please verify the source before scheduling the first publisher."
    echo "::warning::Public ingestion inventory unavailable after three attempts. Garage reader references verified in the API pods." >&2
}

# Garage infrastructure and credentials are operator-owned. Once its suspended
# producer has been provisioned, each release keeps it on the verified app image.
verify_publisher() {
    [[ -n "$publisher_exists" ]] || return 1
    kubectl -n costtorch get cronjob/costtorch-demo-publish-daily -o json | python3 -c '
import json, sys
spec = json.load(sys.stdin)["spec"]
containers = spec["jobTemplate"]["spec"]["template"]["spec"]["containers"]
matches = [item for item in containers if item["name"] == "demo-publish-daily"]
if (spec.get("suspend") is not (sys.argv[2] == "true")
        or len(matches) != 1 or matches[0]["image"] != sys.argv[1]
        or spec.get("schedule") != "47 0,1,2,6,12,18 * * *"
        or spec.get("timeZone") != "Etc/UTC"
        or spec.get("concurrencyPolicy") != "Forbid"):
    sys.exit("Daily publisher image, suspension, or schedule did not match the verified deployment")
container = matches[0]
expected_args = ["--profile-id", "garage-demo-writer", "--bucket", "costtorch-demo-focus",
                 "--prefix", "focus/demo-v2/", "--days", "7", "--scale-bps", "10000",
                 "--stream", "full", "--start-at", sys.argv[3],
                 "--annual-run-rate", "2000000",
                 "--staggered"]
if (container.get("command") != ["/bin/sh", "/usr/local/bin/costtorch-publish-demo-daily"]
        or container.get("args") != expected_args):
    sys.exit("Daily publisher command or storage settings differ from the committed configuration")
expected_refs = {
    "DATABASE_URL": {"secretKeyRef": {"name": "costtorch-database-url", "key": "DATABASE_URL"}},
    "COSTTORCH_S3_CONNECTION_PROFILES": {"configMapKeyRef": {"name": "costtorch-garage-profiles", "key": "writer.json"}},
    "COSTTORCH_GARAGE_WRITE_ACCESS_KEY_ID": {"secretKeyRef": {"name": "costtorch-garage-writer", "key": "AWS_ACCESS_KEY_ID"}},
    "COSTTORCH_GARAGE_WRITE_SECRET_ACCESS_KEY": {"secretKeyRef": {"name": "costtorch-garage-writer", "key": "AWS_SECRET_ACCESS_KEY"}},
}
entries = container.get("env", [])
if (len(entries) != len(expected_refs)
        or {item.get("name"): item.get("valueFrom") for item in entries} != expected_refs
        or any(set(item) != {"name", "valueFrom"} for item in entries)):
    sys.exit("Daily publisher credential references differ from the committed configuration")
' "$COSTTORCH_IMAGE" "$1" "$COSTTORCH_DEMO_START_AT"
}

active_demo_jobs() {
    kubectl -n costtorch get jobs -o json | python3 -c '
import json, sys
for job in json.load(sys.stdin)["items"]:
    metadata = job.get("metadata", {})
    name = metadata["name"]
    template = job.get("spec", {}).get("template", {})
    label_sets = (metadata.get("labels", {}), template.get("metadata", {}).get("labels", {}))
    components = {labels.get("app.kubernetes.io/component") for labels in label_sets
                  if labels.get("app.kubernetes.io/name") == "costtorch"}
    owners = {owner.get("name") for owner in metadata.get("ownerReferences", [])
              if owner.get("kind") == "CronJob"}
    legacy = (name == "costtorch-seed" or name.startswith("costtorch-seed-growth-")
              or bool(components & {"seed", "seed-growth"})
              or "costtorch-seed-growth" in owners
              or any(container.get("name") == "seed-growth"
                     for container in template.get("spec", {}).get("containers", [])))
    publisher = (name.startswith("costtorch-demo-publish-daily-")
                 or "demo-publish-daily" in components
                 or "costtorch-demo-publish-daily" in owners)
    if not legacy and (sys.argv[1] == "legacy" or not publisher):
        continue
    terminal = any(condition.get("status") == "True" and
                   condition.get("type") in ("Complete", "Failed")
                   for condition in job.get("status", {}).get("conditions", []))
    if not terminal:
        print(name)
' "${1:-all}"
}

no_active_legacy_jobs() {
    local jobs
    jobs=$(active_demo_jobs legacy) || return 1
    [[ -z "$jobs" ]]
}

# A retry must verify the whole delivery, not just a matching image tag.
# A completed retirement also requires no leftover manual direct-database writer.
if [[ "$previous_image" == "$COSTTORCH_IMAGE" && -z "$cron_exists" && -n "$publisher_exists" ]] \
    && no_active_legacy_jobs \
    && verify_publisher false \
    && kubectl -n costtorch rollout status deployment/costtorch --timeout="${rollout_wait}s" \
    && verify_pods && public_health; then
    verify_demo_source
    echo "Already deployed ${COSTTORCH_IMAGE}; public health, pods, and demo schedule verified"
    exit 0
fi

on_exit() {
    result=$?
    trap - EXIT
    if [[ "$result" != 0 ]]; then
        if [[ -n "$cron_exists" ]]; then
            if kubectl -n costtorch patch cronjob/costtorch-seed-growth --type=merge \
                -p '{"spec":{"suspend":true}}'; then
                echo "Legacy demo reconciliation remains suspended." >&2
            else
                echo "Could not confirm CronJob suspension; inspect the cluster immediately." >&2
            fi
        fi
        if [[ -n "$publisher_exists" ]]; then
            if kubectl -n costtorch patch cronjob/costtorch-demo-publish-daily --type=merge \
                -p '{"spec":{"suspend":true}}'; then
                echo "Daily S3 publishing remains suspended." >&2
            else
                echo "Could not confirm daily publisher suspension; inspect the cluster immediately." >&2
            fi
        fi
        echo "Deployment failed. Inspect persistent failures before recovery; no automatic image rollback was attempted." >&2
        echo "Previous image: ${previous_image}; target: ${COSTTORCH_IMAGE}. Inspect migrations, application health and demo jobs before resuming the S3 publisher. Do not restore the retired direct writer." >&2
    fi
    exit "$result"
}
trap on_exit EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

if [[ -n "$cron_exists" ]]; then
    kubectl -n costtorch patch cronjob/costtorch-seed-growth --type=merge \
        -p '{"spec":{"suspend":true}}'
fi
if [[ -n "$publisher_exists" ]]; then
    kubectl -n costtorch patch cronjob/costtorch-demo-publish-daily --type=merge \
        -p '{"spec":{"suspend":true}}'
fi

# Suspension does not stop jobs already created. Let both scheduled jobs and
# explicit bootstrap jobs finish; never delete a billing writer to deploy.
deadline=$((SECONDS + seed_wait))
while true; do
    active_seeds=$(active_demo_jobs)
    [[ -n "$active_seeds" ]] || break
    if (( SECONDS >= deadline )); then
        fail "Timed out waiting for demo jobs: ${active_seeds}"
    fi
    echo "Waiting for demo jobs: ${active_seeds}"
    sleep 5
done

# Retire scheduling only. Orphaned completed Jobs and all database history remain.
if [[ -n "$cron_exists" ]]; then
    kubectl -n costtorch delete cronjob/costtorch-seed-growth --ignore-not-found --cascade=orphan --wait=true --timeout=60s
fi
remaining_legacy=$(kubectl -n costtorch get cronjob/costtorch-seed-growth --ignore-not-found -o name)
[[ -z "$remaining_legacy" ]] || fail "Legacy demo CronJob still exists after retirement"
cron_exists=

render_manifest() {
    python3 - "$manifest_dir/jobs/$1" "$COSTTORCH_IMAGE" "$2" "$COSTTORCH_DEMO_START_AT" <<'PY'
from pathlib import Path
import re
import sys

manifest = Path(sys.argv[1]).read_text()
placeholder = "registry.example.com/costtorch/costtorch:latest"
if manifest.count("image: " + placeholder) != 1:
    sys.exit("Expected exactly one deployment image placeholder")
manifest = manifest.replace(placeholder, sys.argv[2])
if sys.argv[3] == "suspended":
    if manifest.count("SET_DEMO_START_AT") != 1:
        sys.exit("Expected exactly one demo start time placeholder")
    manifest = manifest.replace("SET_DEMO_START_AT", sys.argv[4])
    manifest = re.sub(r"^  suspend:.*\n", "", manifest, flags=re.MULTILINE)
    if manifest.count("\nspec:\n") != 1:
        sys.exit("Expected exactly one CronJob spec")
    manifest = manifest.replace("\nspec:\n", "\nspec:\n  suspend: true\n", 1)
sys.stdout.write(manifest)
PY
}

kubectl -n costtorch delete job costtorch-migrate --ignore-not-found --wait=true
render_manifest migrate-job.yaml unchanged | kubectl -n costtorch apply -f -
"$manifest_dir/jobs/wait-for-job.sh" costtorch costtorch-migrate "$migration_wait"

# Set image, explicit access, and probes in one rollout; never start
# the private-default image before its serving configuration is present.
application_patch=$(python3 - "$COSTTORCH_IMAGE" "$access_mode" <<'PY'
import json
import sys

env = [{"name": "COSTTORCH_ACCESS_MODE", "value": sys.argv[2]}]
if sys.argv[2] == "public_read":
    env += [{"name": name, "valueFrom": {"secretKeyRef": {"name": "costtorch-access", "key": name}}}
            for name in ("COSTTORCH_READER_KEY", "COSTTORCH_WRITER_KEY")]
else:
    env += [{"name": name, "$patch": "delete"} for name in ("COSTTORCH_READER_KEY", "COSTTORCH_WRITER_KEY")]
print(json.dumps({"spec": {"template": {"spec": {"containers": [{
    "name": "costtorch", "image": sys.argv[1],
    "env": env,
    "readinessProbe": {"httpGet": {"path": "/api/v1/ready"}},
    "livenessProbe": {"httpGet": {"path": "/api/v1/live"}},
}]}}}}))
PY
)
kubectl -n costtorch patch deployment/costtorch --type=strategic -p "$application_patch"
kubectl -n costtorch rollout status deployment/costtorch --timeout="${rollout_wait}s"
running_image=$(kubectl -n costtorch get deployment/costtorch \
    -o jsonpath='{.spec.template.spec.containers[?(@.name=="costtorch")].image}')
[[ "$running_image" == "$COSTTORCH_IMAGE" ]] || fail "Deployment image does not match the target revision"
verify_pods

healthy=false
for ((attempt = 1; attempt <= health_attempts; attempt++)); do
    if public_health; then
        healthy=true
        break
    fi
    sleep 2
done
[[ "$healthy" == true ]] || fail "Public health endpoint did not verify status ok and revision ${short_sha}"
verify_demo_source

# Apply suspended first, so an immediately due slot cannot run an unverified
# manifest. The recurring writer always uses the same verified image as the app.
publisher_exists=cronjob/costtorch-demo-publish-daily
render_manifest publish-daily-cronjob.yaml suspended | kubectl -n costtorch apply -f -
verify_publisher true
kubectl -n costtorch patch cronjob/costtorch-demo-publish-daily --type=merge \
    -p '{"spec":{"suspend":false}}'
verify_publisher false
echo "Deployed ${COSTTORCH_IMAGE}; legacy direct writer retired and S3 demo publisher resumed at $COSTTORCH_PUBLIC_URL"
