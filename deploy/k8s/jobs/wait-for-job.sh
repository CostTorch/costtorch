#!/bin/sh
# Wait for a Kubernetes Job to reach a terminal state, exiting the instant it
# either Completes OR Fails.
#
# Why not `kubectl wait --for=condition=Complete`? That only returns when
# `Complete=True` (or the timeout). A *failed* job never sets Complete, so it
# burns the entire timeout — a 1200s seed job that crashes in 1s still wastes
# 20 minutes. This polls both terminal conditions and bails on whichever fires.
#
# Usage: wait-for-job.sh <namespace> <job-name> <timeout_seconds>
# Exit: 0 on Complete, 1 on Failed/timeout (after printing the job's logs).
set -eu

if [ -n "${COSTTORCH_KUBE_CONTEXT:-}" ]; then
    kubectl() { command kubectl --context="$COSTTORCH_KUBE_CONTEXT" "$@"; }
fi

ns="$1"
job="$2"
timeout="$3"
deadline=$(( $(date +%s) + timeout ))

logs() { kubectl -n "$ns" logs "job/$job" --tail=50 2>/dev/null || true; }

while [ "$(date +%s)" -lt "$deadline" ]; do
    complete=$(kubectl -n "$ns" get job "$job" \
        -o jsonpath='{.status.conditions[?(@.type=="Complete")].status}' 2>/dev/null || true)
    failed=$(kubectl -n "$ns" get job "$job" \
        -o jsonpath='{.status.conditions[?(@.type=="Failed")].status}' 2>/dev/null || true)
    if [ "$complete" = "True" ]; then
        echo "✅ $job complete"
        exit 0
    fi
    if [ "$failed" = "True" ]; then
        echo "❌ $job failed — logs:"
        logs
        exit 1
    fi
    sleep 5
done

echo "❌ $job timed out (${timeout}s) — logs:"
logs
exit 1
