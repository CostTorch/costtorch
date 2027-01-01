#!/usr/bin/env python3
"""Run PostgreSQL tests and remove only this invocation's disposable databases.

Usage: python3 scripts/database_tests.py [-p costtorch-api --test integration_api ...]
Requires DATABASE_URL with CREATEDB privileges and psql on PATH.
"""

import os
import re
import shutil
import signal
import subprocess
import sys
import uuid
from urllib.parse import parse_qsl, unquote, urlsplit


DEFAULT_DATABASE_URL = "postgres://costtorch:costtorch@localhost:5433/postgres"


def owned_database_prefix(run_id: str) -> str:
    if not re.fullmatch(r"[0-9a-fA-F]{16}", run_id):
        raise ValueError("test run identifier must contain exactly 16 hexadecimal characters")
    return f"costtorch_test_{run_id}_"


def cleanup_sql(run_id: str) -> str:
    prefix = owned_database_prefix(run_id)
    return (
        "SELECT format('DROP DATABASE %I WITH (FORCE)', datname) FROM pg_database "
        f"WHERE starts_with(datname, '{prefix}') AND datname <> current_database()\n"
        r"\gexec" + "\n"
    )


def psql_environment(environment: dict) -> dict:
    result = dict(environment)
    url = urlsplit(environment.get("DATABASE_URL", DEFAULT_DATABASE_URL))
    if url.scheme not in ("postgres", "postgresql"):
        raise ValueError("DATABASE_URL must be a PostgreSQL connection URI")
    # Fresh Compose instances have postgres and costtorch_dev; the role's name
    # is not necessarily a database. Explicit URL and libpq settings still win.
    database = unquote(url.path.lstrip("/")) or environment.get("PGDATABASE") or "postgres"
    result.update(PGHOST=url.hostname or "", PGPORT=str(url.port or 5432), PGDATABASE=database)
    if url.username is not None:
        result["PGUSER"] = unquote(url.username)
    if url.password is not None:
        result["PGPASSWORD"] = unquote(url.password)
    for key, value in parse_qsl(url.query):
        name = {"application_name": "PGAPPNAME", "connect_timeout": "PGCONNECT_TIMEOUT", "dbname": "PGDATABASE"}.get(key, "PG" + key.replace("_", "").upper())
        result[name] = value
    return result


def stop_process_group(child: subprocess.Popen) -> None:
    try:
        os.killpg(child.pid, signal.SIGTERM)
        # Leave time for run-scoped cleanup before CI escalates cancellation.
        child.wait(timeout=2)
    except subprocess.TimeoutExpired:
        child.kill()
        child.wait()
    except ProcessLookupError:
        pass
    finally:
        # Cargo may exit before its test binary; do not leave descendants running.
        try:
            os.killpg(child.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass


def main() -> int:
    psql = shutil.which("psql")
    if not psql:
        print("PostgreSQL tests require psql on PATH for safe run-scoped cleanup", file=sys.stderr)
        return 1
    run_id = uuid.uuid4().hex[:16]
    environment = dict(os.environ, COSTTORCH_TEST_RUN_ID=run_id)
    admin_environment = psql_environment(environment)
    environment["PGDATABASE"] = admin_environment["PGDATABASE"]
    arguments = sys.argv[1:] or ["--workspace", "--all-features", "--locked", "--no-fail-fast", "--", "--ignored"]
    interrupted = None
    waiting = False

    def interrupt(signum, _frame):
        nonlocal interrupted
        if interrupted is None:
            interrupted = signum
            if waiting:
                raise KeyboardInterrupt

    # Record signals received during spawn, but wait until Popen has returned
    # a process group handle before interrupting. Let cleanup finish on retries.
    previous = {sig: signal.signal(sig, interrupt) for sig in (signal.SIGINT, signal.SIGTERM)}
    status = 1
    try:
        child = subprocess.Popen(["cargo", "test", *arguments], env=environment, start_new_session=True)
        try:
            waiting = True
            if interrupted is not None:
                raise KeyboardInterrupt
            status = child.wait()
        except KeyboardInterrupt:
            stop_process_group(child)
        finally:
            waiting = False
    finally:
        try:
            # Keep the connection URI out of command-line arguments and logs.
            cleanup = subprocess.run(
                [psql, "-X", "-q", "-v", "ON_ERROR_STOP=1"],
                input=cleanup_sql(run_id), text=True, env=admin_environment,
                start_new_session=True, check=False,
            )
            if cleanup.returncode:
                print(f"Failed to clean test run {run_id}; retain this identifier for recovery", file=sys.stderr)
                if status == 0:
                    status = cleanup.returncode
        finally:
            for sig, handler in previous.items():
                signal.signal(sig, handler)
    return 128 + interrupted if interrupted else status


if __name__ == "__main__":
    sys.exit(main())
