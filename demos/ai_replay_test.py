"""Tests of demos/ai_replay.py: python3 -m unittest discover -s demos -p '*_test.py'."""

import json
import os
import sys
import threading
import unittest
import urllib.error
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import ai_replay  # noqa: E402


def sse_events(body):
    """The JSON payloads of an SSE body, in order."""
    events = []
    for line in body.decode("utf-8").splitlines():
        if line.startswith("data: "):
            events.append(json.loads(line[len("data: "):]))
    return events


def text_of(events, kind="text_delta", field="text"):
    return "".join(
        e["delta"][field]
        for e in events
        if e["type"] == "content_block_delta" and e["delta"]["type"] == kind
    )


def request_body(tool_results=None):
    """A Messages API request whose last user message carries `tool_results`."""
    messages = [{"role": "user", "content": [{"type": "text", "text": "Why is it slow?"}]}]
    if tool_results is not None:
        messages.append({"role": "assistant", "content": [{"type": "text", "text": "…"}]})
        messages.append(
            {
                "role": "user",
                "content": [
                    {"type": "tool_result", "tool_use_id": f"toolu_demo_{i}", "content": text}
                    for i, text in enumerate(tool_results, 1)
                ],
            }
        )
    return {"model": "claude-opus-5-5", "stream": True, "messages": messages}


class ReplayTest(unittest.TestCase):
    def serve(self, scenario):
        scenario.setdefault("chunk_delay_ms", 0)
        server = ai_replay.serve(scenario, 0)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        self.url = f"http://127.0.0.1:{server.server_address[1]}/v1/messages"

    def post(self, body):
        req = urllib.request.Request(
            self.url,
            data=json.dumps(body).encode("utf-8"),
            headers={"content-type": "application/json", "x-api-key": "demo-not-a-real-key"},
            method="POST",
        )
        try:
            with urllib.request.urlopen(req, timeout=5) as resp:
                return resp.status, resp.read()
        except urllib.error.HTTPError as err:
            return err.code, err.read()

    def test_text_reply_streams_in_order(self):
        self.serve({"replies": [{"content": [{"type": "text", "text": "The plan is a full scan."}]}]})
        status, body = self.post(request_body())
        self.assertEqual(status, 200)
        events = sse_events(body)
        types = [e["type"] for e in events]
        self.assertEqual(types[0], "message_start")
        self.assertEqual(types[1], "content_block_start")
        self.assertEqual(types[-3:], ["content_block_stop", "message_delta", "message_stop"])
        self.assertEqual(text_of(events), "The plan is a full scan.")
        self.assertEqual(events[-2]["delta"]["stop_reason"], "end_turn")

    def test_tool_use_reply(self):
        tool = {"type": "tool_use", "name": "run_sql", "input": {"sql": "EXPLAIN ANALYZE SELECT 1"}}
        self.serve({"replies": [{"content": [{"type": "thinking", "text": "Measure first."}, tool]}]})
        status, body = self.post(request_body())
        self.assertEqual(status, 200)
        events = sse_events(body)
        starts = [e["content_block"] for e in events if e["type"] == "content_block_start"]
        self.assertEqual(starts[0]["type"], "thinking")
        self.assertEqual(
            {k: starts[1][k] for k in ("type", "id", "name")},
            {"type": "tool_use", "id": "toolu_demo_1", "name": "run_sql"},
        )
        self.assertEqual(text_of(events, "thinking_delta", "thinking"), "Measure first.")
        partial = text_of(events, "input_json_delta", "partial_json")
        self.assertEqual(json.loads(partial), {"sql": "EXPLAIN ANALYZE SELECT 1"})
        self.assertEqual(events[-2]["delta"]["stop_reason"], "tool_use")

    def test_capture_fills_placeholders(self):
        self.serve(
            {
                "replies": [
                    {
                        "capture": {"before_ms": r"Execution Time: ([0-9.]+) ms"},
                        "content": [{"type": "text", "text": "took {{before_ms}} ms"}],
                    }
                ]
            }
        )
        status, body = self.post(request_body(["Seq Scan on t\nExecution Time: 48.120 ms"]))
        self.assertEqual(status, 200)
        self.assertEqual(text_of(sse_events(body)), "took 48.120 ms")

    def test_tool_result_as_blocks(self):
        self.serve(
            {
                "replies": [
                    {
                        "expect": ["Seq Scan"],
                        "content": [{"type": "text", "text": "ok"}],
                    }
                ]
            }
        )
        status, _ = self.post(request_body([[{"type": "text", "text": "Seq Scan on t"}]]))
        self.assertEqual(status, 200)

    def test_expect_mismatch_is_400_and_does_not_advance(self):
        self.serve(
            {
                "replies": [
                    {"expect": ["Seq Scan on t"], "content": [{"type": "text", "text": "first"}]},
                    {"content": [{"type": "text", "text": "second"}]},
                ]
            }
        )
        status, body = self.post(request_body(["Index Scan using t_idx"]))
        self.assertEqual(status, 400)
        self.assertIn(b"Seq Scan on t", body)
        status, body = self.post(request_body(["Seq Scan on t"]))
        self.assertEqual(status, 200)
        self.assertEqual(text_of(sse_events(body)), "first")

    def test_unknown_placeholder_is_400(self):
        self.serve({"replies": [{"content": [{"type": "text", "text": "{{nope}}"}]}]})
        status, _ = self.post(request_body())
        self.assertEqual(status, 400)

    def test_beyond_the_script_is_400(self):
        self.serve({"replies": [{"content": [{"type": "text", "text": "only"}]}]})
        self.assertEqual(self.post(request_body())[0], 200)
        status, body = self.post(request_body())
        self.assertEqual(status, 400)
        self.assertIn(b"no scripted reply", body)

    def test_usage_is_estimated_from_sizes(self):
        text = "x" * 400
        self.serve({"replies": [{"content": [{"type": "text", "text": text}]}]})
        body = request_body(["y" * 4000])
        status, raw = self.post(body)
        self.assertEqual(status, 200)
        events = sse_events(raw)
        sent = len(json.dumps(body))
        self.assertEqual(events[0]["message"]["usage"]["input_tokens"], sent // 4)
        self.assertEqual(events[-2]["usage"]["output_tokens"], 100)

    def test_unicode_chunks(self):
        text = "48 ms → 0.4 ms — done"
        self.serve({"replies": [{"content": [{"type": "text", "text": text}]}]})
        status, body = self.post(request_body())
        self.assertEqual(status, 200)
        self.assertEqual(text_of(sse_events(body)), text)


if __name__ == "__main__":
    unittest.main()
