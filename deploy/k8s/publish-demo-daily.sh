#!/bin/sh
# Daily FOCUS publisher entry point; credentials come from the operator profile.
# exec preserves cancellation signals and the CLI's failure/receipt exit status.
set -eu
exec costtorch demo-data publish-daily "$@"
