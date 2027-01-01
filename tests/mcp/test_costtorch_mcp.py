"""MCP protocol, routing and credential boundary tests with no external calls."""
import importlib.util
import json
import unittest
from unittest.mock import patch
from pathlib import Path

spec = importlib.util.spec_from_file_location("costtorch_mcp", Path(__file__).parents[2] / "scripts/costtorch_mcp.py")
mcp = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mcp)

class Response:
    def __enter__(self):
        return self
    def __exit__(self, *_):
        pass
    def read(self, _):
        return b'{"success":true,"data":{"id":42}}'

class McpTests(unittest.TestCase):
    def test_invalid_params_and_timeout_are_recoverable(self):
        for params in [None, [], "invalid"]:
            result = mcp.handle({"id":1,"method":"tools/call","params":params})
            self.assertTrue(result["result"]["isError"])
        with patch.object(mcp.urllib.request, "build_opener") as opener:
            opener.return_value.open.side_effect = TimeoutError("credential-secret")
            result = mcp.handle({"id":2,"method":"tools/call","params":{"name":"list_charts","arguments":{}}})
            self.assertTrue(result["result"]["isError"])
            self.assertNotIn("credential-secret", json.dumps(result))

    def test_published_chart_and_query_tools(self):
        with patch.object(mcp.urllib.request, "build_opener") as opener:
            opener.return_value.open.return_value = Response()
            mcp.call("get_chart_result", {"name":"team cost/quarter"})
            self.assertTrue(opener.return_value.open.call_args.args[0].full_url.endswith("/charts/team%20cost%2Fquarter/result"))
            mcp.call("query", {"spec":{"dimensions":[],"metrics":["effective_cost"]}})
            self.assertEqual(json.loads(opener.return_value.open.call_args.args[0].data), {"spec":{"dimensions":[],"metrics":["effective_cost"]}})

    def test_handshake_and_schemas(self):
        result = mcp.handle({"id":1,"method":"initialize"})
        self.assertEqual(result["result"]["protocolVersion"], "2024-11-05")
        tools = mcp.handle({"id":2,"method":"tools/list"})["result"]["tools"]
        commit = next(t for t in tools if t["name"]=="commit_proposal")
        self.assertIn("validation_id", commit["inputSchema"]["required"])
        self.assertIsNone(mcp.handle({"method":"notifications/initialized"}))

    @patch.dict("os.environ", {"COSTTORCH_URL":"https://cost.example", "COSTTORCH_API_KEY":"private-token"})
    def test_edit_forwards_revision_and_proposal_without_id_in_body(self):
        with patch.object(mcp.urllib.request, "build_opener") as opener:
            opener.return_value.open.return_value = Response()
            result = mcp.call("edit_proposal", {"id":12,"expected_revision":3,"proposal":{"title":"Review"}})
            request = opener.return_value.open.call_args.args[0]
            self.assertEqual(request.full_url, "https://cost.example/api/v1/change-sets/12")
            self.assertEqual(json.loads(request.data), {"expected_revision":3,"proposal":{"title":"Review"}})
            self.assertEqual(request.get_header("Authorization"), "Bearer private-token")
            self.assertNotIn("private-token", json.dumps(result))

    @patch.dict("os.environ", {"COSTTORCH_URL":"http://remote.example", "COSTTORCH_API_KEY":"private-token"})
    def test_remote_cleartext_and_path_injection_are_rejected(self):
        with self.assertRaises(ValueError):
            mcp.call("get_proposal", {"id":"../../actors"})
        with self.assertRaises(ValueError):
            mcp.call("list_proposals", {})
        result = mcp.handle({"id":3,"method":"tools/call","params":{"name":"unavailable"}})
        self.assertTrue(result["result"]["isError"])

if __name__ == "__main__":
    unittest.main()
