#!/usr/bin/env python3
"""Replays a scripted conversation as the Anthropic Messages API, for the AI demo.

The recording binary (built with the `demo` feature) sends its requests here
when DATABASETUI_DEMO_AI_URL points at this server (scripts/demos.sh does it
for a tape with `# needs: ai`). Each POST /v1/messages gets the next reply of
the scenario, streamed as server-sent events in the shape the app reads
(src/ai/anthropic/fixtures/*.sse).

Only what the model says and which tools it calls are scripted. The tools run
for real in the app, against the demo database, and their results come back
in the next request; the server reads them to check the scenario still holds
and to fill in the figures of the agent's text. So no number shown in the
recording is invented.

Scenario (JSON):

    {
      "chunk_delay_ms": 30,
      "replies": [
        {
          "expect": ["Seq Scan on order_events"],
          "capture": {"before_ms": "Execution Time: ([0-9.]+) ms"},
          "content": [
            {"type": "thinking", "text": "..."},
            {"type": "text", "text": "... {{before_ms}} ms ..."},
            {"type": "tool_use", "name": "run_sql", "input": {"sql": "..."}}
          ]
        }
      ]
    }

- replies[i] answers the i-th accepted request.
- expect: regular expressions that must all match the text of the
  tool_result blocks of the request's last user message.
- capture: name -> regular expression with one group, searched in the same
  text; the values last for the rest of the conversation.
- {{name}} in any text, thinking or tool input string is replaced by its
  captured value.
- A request that breaks any of this (no reply left, an expectation or a
  capture that does not match, an unknown {{name}}) gets HTTP 400 with the
  reason, and does not advance the scenario: the recording fails visibly.

A real conversation can replace the scripted one: record the model's replies
once with a real key, put them in this shape, and replace every literal
figure that depends on the database (times, row counts) with a capture and
its {{name}}, so that a later recording shows its own figures.

Usage: python3 demos/ai_replay.py SCENARIO.json --port PORT [--log FILE]
Prints "ready" once it listens on 127.0.0.1:PORT; runs until killed.
"""

import argparse
import json
import re
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PLACEHOLDER = re.compile(r"\{\{(\w+)\}\}")
CHUNK = 3


class ScenarioError(Exception):
    """A request the scenario cannot answer."""


class Replay:
    """The scenario, how far it has got and the values captured so far."""

    def __init__(self, scenario, log=None):
        self.replies = scenario["replies"]
        self.delay = scenario.get("chunk_delay_ms", 30) / 1000
        self.position = 0
        self.captures = {}
        self.tool_ids = 0
        self.log = log
        self.lock = threading.Lock()

    def note(self, text):
        if self.log:
            with open(self.log, "a", encoding="utf-8") as f:
                f.write(text + "\n")

    def next_reply(self, request):
        """The content of the next reply, placeholders filled, and moves on."""
        with self.lock:
            if self.position >= len(self.replies):
                raise ScenarioError(
                    f"no scripted reply for request {self.position + 1} "
                    f"(the scenario has {len(self.replies)})"
                )
            reply = self.replies[self.position]
            results = tool_results_text(request)
            for pattern in reply.get("expect", []):
                if not re.search(pattern, results):
                    raise ScenarioError(
                        f"reply {self.position + 1}: expected {pattern!r} in the tool results, "
                        f"got: {results[:500]!r}"
                    )
            captures = dict(self.captures)
            for name, pattern in reply.get("capture", {}).items():
                found = re.search(pattern, results)
                if not found:
                    raise ScenarioError(
                        f"reply {self.position + 1}: capture {name} ({pattern!r}) found nothing"
                    )
                captures[name] = found.group(1)
            content = [fill(block, captures) for block in reply["content"]]
            self.captures = captures
            self.position += 1
            self.note(f"request {self.position}: accepted; tool results: {results[:2000]!r}")
            return content

    def tool_id(self):
        with self.lock:
            self.tool_ids += 1
            return f"toolu_demo_{self.tool_ids}"


def tool_results_text(request):
    """The text of the tool_result blocks of the request's last user message."""
    users = [m for m in request.get("messages", []) if m.get("role") == "user"]
    if not users or not isinstance(users[-1].get("content"), list):
        return ""
    parts = []
    for block in users[-1]["content"]:
        if block.get("type") != "tool_result":
            continue
        content = block.get("content", "")
        if isinstance(content, str):
            parts.append(content)
        else:
            parts.extend(b.get("text", "") for b in content if isinstance(b, dict))
    return "\n".join(parts)


def fill(value, captures):
    """`value` with every {{name}} replaced; an unknown name is an error."""
    if isinstance(value, str):

        def sub(match):
            name = match.group(1)
            if name not in captures:
                raise ScenarioError(f"unknown placeholder {{{{{name}}}}}")
            return captures[name]

        return PLACEHOLDER.sub(sub, value)
    if isinstance(value, list):
        return [fill(v, captures) for v in value]
    if isinstance(value, dict):
        return {k: fill(v, captures) for k, v in value.items()}
    return value


def tokens(size):
    """An estimate of the tokens of `size` characters (about four per token).

    The token line under each answer shows these: no model counted them, so
    they are estimated from what was really sent and streamed.
    """
    return max(1, size // 4)


def output_size(content):
    """The characters a reply streams: its texts and its tool inputs."""
    size = 0
    for block in content:
        if block["type"] in ("text", "thinking"):
            size += len(block["text"])
        elif block["type"] == "tool_use":
            size += len(json.dumps(block["input"]))
    return size


def chunks(text):
    """`text` in pieces of CHUNK characters (never split inside a character)."""
    return [text[i : i + CHUNK] for i in range(0, len(text), CHUNK)] or [""]


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def do_POST(self):
        replay = self.server.replay
        length = int(self.headers.get("content-length", 0))
        raw = self.rfile.read(length)
        try:
            request = json.loads(raw or b"{}")
        except ValueError:
            request = {}
        if self.path.rstrip("/") != "/v1/messages":
            return self.fail(404, f"unknown path {self.path}")
        try:
            content = replay.next_reply(request)
        except ScenarioError as err:
            replay.note(f"rejected: {err}")
            return self.fail(400, str(err))
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("cache-control", "no-cache")
        self.send_header("connection", "close")
        self.end_headers()
        self.stream(content, replay, len(raw))
        self.close_connection = True

    def fail(self, status, message):
        body = json.dumps(
            {"type": "error", "error": {"type": "invalid_request_error", "message": message}}
        ).encode("utf-8")
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def event(self, payload):
        data = json.dumps(payload, ensure_ascii=False)
        self.wfile.write(f"event: {payload['type']}\ndata: {data}\n\n".encode("utf-8"))
        self.wfile.flush()

    def stream(self, content, replay, request_size):
        self.event(
            {
                "type": "message_start",
                "message": {
                    "id": f"msg_demo_{replay.position}",
                    "type": "message",
                    "role": "assistant",
                    "content": [],
                    "model": "claude-opus-5-5",
                    "stop_reason": None,
                    "usage": {"input_tokens": tokens(request_size), "output_tokens": 1},
                },
            }
        )
        stop = "end_turn"
        for index, block in enumerate(content):
            kind = block["type"]
            if kind == "text":
                self.event(
                    {"type": "content_block_start", "index": index, "content_block": {"type": "text", "text": ""}}
                )
                for piece in chunks(block["text"]):
                    self.event(
                        {"type": "content_block_delta", "index": index, "delta": {"type": "text_delta", "text": piece}}
                    )
                    time.sleep(replay.delay)
            elif kind == "thinking":
                self.event(
                    {
                        "type": "content_block_start",
                        "index": index,
                        "content_block": {"type": "thinking", "thinking": "", "signature": ""},
                    }
                )
                for piece in chunks(block["text"]):
                    self.event(
                        {
                            "type": "content_block_delta",
                            "index": index,
                            "delta": {"type": "thinking_delta", "thinking": piece},
                        }
                    )
                    time.sleep(replay.delay)
                self.event(
                    {
                        "type": "content_block_delta",
                        "index": index,
                        "delta": {"type": "signature_delta", "signature": "demo"},
                    }
                )
            elif kind == "tool_use":
                stop = "tool_use"
                self.event(
                    {
                        "type": "content_block_start",
                        "index": index,
                        "content_block": {"type": "tool_use", "id": replay.tool_id(), "name": block["name"], "input": {}},
                    }
                )
                self.event(
                    {
                        "type": "content_block_delta",
                        "index": index,
                        "delta": {"type": "input_json_delta", "partial_json": json.dumps(block["input"])},
                    }
                )
            else:
                raise ValueError(f"unknown block type {kind!r} in the scenario")
            self.event({"type": "content_block_stop", "index": index})
        self.event(
            {
                "type": "message_delta",
                "delta": {"stop_reason": stop, "stop_sequence": None},
                "usage": {"output_tokens": tokens(output_size(content))},
            }
        )
        self.event({"type": "message_stop"})


def serve(scenario, port, log=None):
    """A server on 127.0.0.1:`port` (0: any free port) replaying `scenario`."""
    server = ThreadingHTTPServer(("127.0.0.1", port), Handler)
    server.replay = Replay(scenario, log)
    return server


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("scenario")
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--log")
    args = parser.parse_args()
    with open(args.scenario, encoding="utf-8") as f:
        scenario = json.load(f)
    server = serve(scenario, args.port, args.log)
    print("ready", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    return 0


if __name__ == "__main__":
    sys.exit(main())
