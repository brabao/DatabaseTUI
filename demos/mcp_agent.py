#!/usr/bin/env python3
"""A demo MCP client for the `mcp` recording (demos/mcp.tape).

    python3 demos/mcp_agent.py <scenario.json> -- databasetui mcp --write

It starts the server, speaks MCP to it over standard input and output (newline-delimited
JSON-RPC, the `initialize` handshake) and plays a scenario: the questions the tape types,
the tools the "agent" calls and what it answers. Only the agent's words are scripted. The
tool calls go to the real `databasetui mcp`, their results are shown as they come back, and
the figures of the answers are taken from them: a call's `capture` names values of its
result (`rows.0.name`), and an answer's `{{name}}` is filled in with them.

A scenario is a JSON list of steps, each one of:

    {"user": "<what the tape types, checked>"}
    {"call": "<tool>", "args": {...}, "capture": {"<name>": "<path>"}, "approve": true}
    {"say": "<the agent's answer, with {{name}}>"}

A call with "approve" asks "Allow? [y/N]" first, as MCP clients do before a tool that
writes. Anything that breaks the scenario (other typing, an error result, a missing value,
a refused approval) stops with exit code 1 and a message on standard error, so a recording
cannot show something the server did not do.

The client is generic on purpose: it imitates no real product. Standard library only.
"""

import json
import re
import shutil
import subprocess
import sys
import time


class ScenarioError(Exception):
    """The scenario does not hold."""


def pick(value, path):
    """The value at `path` (keys and list indexes separated by dots) inside `value`."""
    for part in path.split("."):
        try:
            value = value[int(part)] if isinstance(value, list) else value[part]
        except (KeyError, IndexError, ValueError, TypeError):
            raise ScenarioError(f"no {path!r} in the result") from None
    return value


def shown(value):
    """A value as the agent would write it: a whole float without its `.0`."""
    if isinstance(value, float) and value.is_integer():
        return str(int(value))
    return str(value)


def fill(text, captures):
    """`text` with each `{{name}}` replaced by `captures[name]` (KeyError when missing)."""
    return re.sub(r"\{\{(\w+)\}\}", lambda m: shown(captures[m.group(1)]), text)


def wrap(text, width):
    """`text` in lines of at most `width` characters, broken at spaces (a longer word
    stands alone on its line)."""
    lines = []
    for word in text.split():
        if lines and len(lines[-1]) + 1 + len(word) <= width:
            lines[-1] += " " + word
        else:
            lines.append(word)
    return lines


def summary(tool, result):
    """The one-line summary shown under a tool call."""
    if tool == "list_tables":
        return ", ".join(t["name"] for t in result.get("tables", []))
    if tool == "execute" or result.get("rows_affected") is not None:
        n = result.get("rows_affected") or 0
        return f"{n} row{'' if n == 1 else 's'} affected"
    n = len(result.get("rows", []))
    return f"{n} row{'' if n == 1 else 's'}"


def banner(command, tools):
    """The first line of the screen: the client, the server it started and its tools."""
    name = command[0].rsplit("/", 1)[-1]
    return f"agent · {' '.join([name, *command[1:]])} · {tools} tools"


class Style:
    """ANSI colours of the demos' theme, or nothing when the output is not a terminal."""

    def __init__(self, out):
        on = hasattr(out, "isatty") and out.isatty()
        code = (lambda c: f"\x1b[{c}m") if on else (lambda c: "")
        self.reset, self.bold, self.dim = code(0), code(1), code(2)
        self.cyan, self.magenta, self.yellow, self.green, self.red = (
            code(36), code(35), code(33), code(32), code(31))


class Server:
    """A `databasetui mcp` process and the JSON-RPC exchange with it."""

    def __init__(self, command, env=None):
        self.proc = subprocess.Popen(
            command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            text=True, encoding="utf-8", env=env)
        self.next_id = 0

    def send(self, message):
        self.proc.stdin.write(json.dumps(message) + "\n")
        self.proc.stdin.flush()

    def request(self, method, params):
        self.next_id += 1
        self.send({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params})
        while True:
            line = self.proc.stdout.readline()
            if not line:
                raise ScenarioError(f"the server ended during {method}")
            message = json.loads(line)
            if message.get("id") != self.next_id:
                continue
            if "error" in message:
                raise ScenarioError(f"{method}: {message['error'].get('message')}")
            return message["result"]

    def start(self):
        self.request("initialize", {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "demo-agent", "version": "1"},
        })
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
        return len(self.request("tools/list", {}).get("tools", []))

    def call(self, tool, args):
        result = self.request("tools/call", {"name": tool, "arguments": args})
        content = result.get("structuredContent")
        if result.get("isError") or content is None:
            raise ScenarioError(f"{tool} failed: {json.dumps(content or result)}")
        return content

    def stop(self):
        self.proc.stdin.close()
        try:
            self.proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait()
        self.proc.stdout.close()


def run(steps, command, stdin, out, env=None, pace=0.0):
    """Plays `steps` against the server started by `command`, reading the typing from
    `stdin` and writing the screen to `out`. `pace` slows the agent's words down (seconds
    per word) for the recording."""
    s = Style(out)
    captures = {}

    def write(text=""):
        out.write(text + "\n")
        out.flush()

    def stream(text):
        for i, word in enumerate(text.split(" ")):
            out.write(("" if i == 0 else " ") + word)
            out.flush()
            time.sleep(pace)
        out.write("\n\n")
        out.flush()

    def read(prompt):
        out.write(prompt)
        out.flush()
        line = stdin.readline()
        if not line:
            raise ScenarioError("the input ended")
        return line.rstrip("\n")

    server = Server(command, env)
    try:
        tools = server.start()
        write(f"{s.dim}{banner(command, tools)}{s.reset}")
        write()
        for step in steps:
            if "user" in step:
                typed = read(f"{s.bold}{s.cyan}› {s.reset}")
                if typed.strip() != step["user"]:
                    raise ScenarioError(f"typed {typed!r}, expected {step['user']!r}")
                write()
            elif "call" in step:
                tool, args = step["call"], step.get("args", {})
                connection = args.get("connection")
                where = f" {s.dim}connection: {json.dumps(connection)}{s.reset}" if connection else ""
                write(f"{s.magenta}●{s.reset} databasetui.{s.cyan}{tool}{s.reset}{where}")
                if "sql" in args:
                    width = shutil.get_terminal_size((100, 24)).columns - 5
                    for line in wrap(args["sql"], width):
                        write(f"  {s.dim}│ {line}{s.reset}")
                if step.get("approve"):
                    answer = read(f"  {s.yellow}{tool} can write. Allow? [y/N] {s.reset}")
                    if answer.strip().lower() != "y":
                        write(f"  {s.red}└ not run{s.reset}")
                        raise ScenarioError(f"{tool} was not approved")
                time.sleep(pace * 4)
                result = server.call(tool, args)
                for name, path in step.get("capture", {}).items():
                    captures[name] = pick(result, path)
                write(f"  {s.dim}└ {summary(tool, result)}{s.reset}")
                write()
            elif "say" in step:
                time.sleep(pace * 6)
                stream(fill(step["say"], captures))
            else:
                raise ScenarioError(f"unknown step {step!r}")
    finally:
        server.stop()


def main(argv):
    if len(argv) < 3 or argv[1] != "--":
        print("usage: mcp_agent.py <scenario.json> -- <server command…>", file=sys.stderr)
        return 2
    with open(argv[0], encoding="utf-8") as f:
        steps = json.load(f)
    try:
        run(steps, argv[2:], sys.stdin, sys.stdout, pace=0.045)
    except ScenarioError as e:
        print(f"mcp_agent: {e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
