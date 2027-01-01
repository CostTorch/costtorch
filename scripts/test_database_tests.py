"""Safety tests for the disposable PostgreSQL test supervisor."""

import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest

from database_tests import cleanup_sql, owned_database_prefix, psql_environment


class DatabaseTestSupervisorTests(unittest.TestCase):
    def test_cleanup_is_restricted_to_one_exact_run_prefix(self):
        run_id = "0123456789abcdef"
        self.assertEqual(owned_database_prefix(run_id), "costtorch_test_0123456789abcdef_")
        sql = cleanup_sql(run_id)
        self.assertIn("starts_with(datname, 'costtorch_test_0123456789abcdef_')", sql)
        self.assertIn("datname <> current_database()", sql)
        self.assertNotIn("LIKE", sql)
        self.assertIn("%I", sql)

    def test_connection_uri_is_translated_to_libpq_environment(self):
        environment = psql_environment({"DATABASE_URL": "postgres://user:p%40ss@localhost:5433/test_db?sslmode=require"})
        self.assertEqual(environment["PGHOST"], "localhost")
        self.assertEqual(environment["PGPORT"], "5433")
        self.assertEqual(environment["PGDATABASE"], "test_db")
        self.assertEqual(environment["PGUSER"], "user")
        self.assertEqual(environment["PGPASSWORD"], "p@ss")
        self.assertEqual(environment["PGSSLMODE"], "require")

    def test_host_only_url_uses_postgres_for_tests_and_cleanup(self):
        env = {"DATABASE_URL": "postgres://costtorch@localhost:5433"}
        self.assertEqual(psql_environment(env)["PGDATABASE"], "postgres")
        env["PGDATABASE"] = "maintenance"
        self.assertEqual(psql_environment(env)["PGDATABASE"], "maintenance")

    def test_explicit_database_query_override_is_preserved(self):
        env = {"DATABASE_URL": "postgres://costtorch@localhost:5433/?dbname=maintenance"}
        self.assertEqual(psql_environment(env)["PGDATABASE"], "maintenance")

    def test_cancellation_stops_cargo_descendants_and_cleans_its_run(self):
        supervisor = Path(__file__).with_name("database_tests.py")
        for sig in (signal.SIGTERM, signal.SIGINT):
            with self.subTest(signal=sig), tempfile.TemporaryDirectory() as directory:
                temp = Path(directory)
                # The grandchild marks delivery of the group signal. The fake Cargo
                # process waits for it, just as Cargo waits for a test executable.
                worker = temp / "worker.py"
                worker.write_text(
                    "import os, pathlib, signal, sys\n"
                    "def stop(*_):\n"
                    "    pathlib.Path('stopped').touch()\n"
                    "    sys.exit(0)\n"
                    "signal.signal(signal.SIGTERM, stop)\n"
                    "signal.alarm(10)\n"
                    "pathlib.Path('ready').write_text(os.environ['COSTTORCH_TEST_RUN_ID'])\n"
                    "signal.pause()\n"
                )
                cargo = temp / "cargo"
                cargo.write_text(
                    f"#!{sys.executable}\n"
                    "import signal, subprocess, sys\n"
                    "signal.signal(signal.SIGTERM, lambda *_: None)\n"
                    "sys.exit(subprocess.call([sys.executable, 'worker.py']))\n"
                )
                psql = temp / "psql"
                psql.write_text("#!/bin/sh\ncat > cleanup.sql\n")
                cargo.chmod(0o700)
                psql.chmod(0o700)
                env = os.environ | {"PATH": f"{temp}:{os.environ['PATH']}", "DATABASE_URL": "postgres://test@localhost"}
                with subprocess.Popen([sys.executable, str(supervisor.absolute())], env=env, cwd=temp) as proc:
                    try:
                        deadline = time.monotonic() + 5
                        while not (temp / "ready").exists():
                            self.assertLess(time.monotonic(), deadline, "test process did not start")
                            time.sleep(0.01)
                        proc.send_signal(sig)
                        self.assertEqual(proc.wait(timeout=5), 128 + sig)
                    finally:
                        if proc.poll() is None:
                            proc.kill()
                self.assertTrue((temp / "stopped").is_file())
                self.assertEqual((temp / "cleanup.sql").read_text(), cleanup_sql((temp / "ready").read_text()))

    def test_invalid_run_identifiers_cannot_be_used_in_sql(self):
        for value in ("", "0123456789abcde", "0123456789abcdef0", "'; DROP DATABASE x", "_" * 16):
            with self.subTest(value=value), self.assertRaises(ValueError):
                owned_database_prefix(value)


if __name__ == "__main__":
    unittest.main()
