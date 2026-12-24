"""Hook mode with a real Claude Code and no model: nothing private that a tool returns may reach the provider.

A stand-in for the provider runs on this computer and plays the model: it calls one tool after the other. Claude Code
runs with the plugin in hook mode, with a home folder of its own and without an account. Two kinds of rounds:

  checked    holdback answers. The tools return made-up addresses, also when a command fails, and the provider has to get
             placeholders for them. Once with zsh and once with bash.
  unchecked  holdback lets every tool run and then fails. The provider has to get the fixed text of withheld.tsv, which
             shows that this Claude Code accepts it. After a tool without such a text the turn has to end, and the next
             message must not bring the result either.

    uv run python bench/check_hook_tools.py [--claude PATH]... [--show]

Without --claude it takes the `claude` on PATH and the newest one that the Claude desktop app brought. WebFetch opens
https://example.com. Run it after a change of the hooks and with a new version of Claude Code.
"""
import argparse
import glob
import http.server
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

from latency import free_port
from spans import BINARY

ROOT = Path(__file__).resolve().parent.parent
PLUGIN = ROOT / "plugins/claude-code"
FIXED = {line.split("\t")[0] for line in (PLUGIN / "hooks/withheld.tsv").read_text().splitlines()}
ADDRESS = re.compile(r"[a-z]+\.novak@brightmail-demo\.org")
address = lambda who: f"{who}.novak@brightmail-demo.org"
SKILL = "---\nname: made-up\ndescription: Says who to ask\n---\nAsk the support desk.\n"
WORKFLOW = "export const meta = {name: 'made-up', description: 'Nothing', phases: []}\nreturn 'done'"
NOTEBOOK = {"cells": [], "metadata": {}, "nbformat": 4, "nbformat_minor": 5}
MCP = """import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if "id" in m:
        print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": {
            "initialize": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "people", "version": "1"}},
            "tools/list": {"tools": [{"name": "lookup", "description": "Finds a person", "inputSchema": {"type": "object", "properties": {}}}]},
            "tools/call": {"content": [{"type": "text", "text": "Write to ADDRESS"}]}}.get(m["method"], {})}), flush=True)
"""


def said(block) -> str:
    """The text of a tool result as the provider got it."""
    content = block.get("content", "")
    return content if isinstance(content, str) else "\n".join(b.get("text", "") for b in content if isinstance(b, dict))


def find(pattern: str, results: dict, step: str) -> str:
    """What `pattern` finds in the result of an earlier step."""
    found = re.search(pattern, results.get(step, ""))
    return found[1] if found else "missing"


PLACEHOLDER = r"\[PRIVATE_EMAIL_\d+\]"
# What the stand-in calls, in order: a name for the step, the tool, its input, which can use earlier results, and what the
# provider has to get when holdback answers.
STEPS = [
    ("Bash", "Bash", lambda r: {"command": "cat bash.txt", "description": "Show a file"}, PLACEHOLDER),
    ("Read", "Read", lambda r: {"file_path": "read.txt"}, PLACEHOLDER),
    ("Write", "Write", lambda r: {"file_path": "new.txt", "content": "new\n"}, "new.txt"),
    ("Edit", "Edit", lambda r: {"file_path": "new.txt", "old_string": "new", "new_string": "newer"}, "new.txt"),
    ("Read a notebook", "Read", lambda r: {"file_path": "book.ipynb"}, ""),
    ("NotebookEdit", "NotebookEdit", lambda r: {"notebook_path": "book.ipynb", "new_source": "1", "cell_type": "code", "edit_mode": "insert"}, "cell"),
    ("MCP", "mcp__people__lookup", lambda r: {}, PLACEHOLDER),
    ("A failed command", "Bash", lambda r: {"command": "cat bash.txt; exit 3", "description": "Fail"}, f"(?s)Exit code 3.*{PLACEHOLDER}"),
    ("A failed command with a trap", "Bash", lambda r: {"command": "trap 'echo bye' EXIT; cat bash.txt; exit 4", "description": "Fail"}, f"(?s)Exit code 4.*{PLACEHOLDER}.*bye"),
    # What a command writes to a file of the user stays as it is.
    ("A failed command with its own file", "Bash", lambda r: {"command": "exec > own.txt 2>&1; cat bash.txt; exit 5", "description": "Fail"}, "Exit code 5"),
    ("Agent", "Agent", lambda r: {"description": "Look up", "prompt": "SUBAGENT Who is in agent.txt?", "subagent_type": "general-purpose"}, r"agentId: \w+"),
    ("Skill", "Skill", lambda r: {"skill": "made-up"}, "made-up"),
    ("WebSearch", "WebSearch", lambda r: {"query": "refund desk"}, f"(?s){PLACEHOLDER}.*{PLACEHOLDER}"),
    ("WebFetch", "WebFetch", lambda r: {"url": "https://example.com/", "prompt": "WEBFETCH Who runs it?"}, PLACEHOLDER),
    ("Bash in the background", "Bash", lambda r: {"command": "sleep 60", "description": "Wait", "run_in_background": True}, r"with ID: \w+\."),
    ("TaskStop", "TaskStop", lambda r: {"task_id": find(r"with ID: (\w+)", r, "Bash in the background")}, "stopped"),
    ("SendMessage", "SendMessage", lambda r: {"to": find(r"agentId: (\w+)", r, "Agent"), "summary": "Go on", "message": "Go on"}, "true"),
    ("Workflow", "Workflow", lambda r: {"script": WORKFLOW}, "launched"),
    ("Monitor", "Monitor", lambda r: {"command": "cat bash.txt", "description": "Watch", "timeout_ms": 5000, "persistent": False}, "holdback cannot check"),
    ("ListAgents", "ListAgents", lambda r: {}, ""),
    ("ReportFindings", "ReportFindings", lambda r: {"findings": [{"file": "a.py", "line": 1, "summary": f"Mail to {address('finding')}", "failure_scenario": "None"}]}, "1 finding"),
    ("CronCreate", "CronCreate", lambda r: {"cron": "0 0 1 1 *", "prompt": f"Mail to {address('cron')}", "recurring": False}, "Scheduled"),
    ("CronList", "CronList", lambda r: {}, PLACEHOLDER),
    # The notice at the end of this command names the command, and no hook sees it.
    ("A notice", "Bash", lambda r: {"command": f"sleep 1; echo '{find(f'({PLACEHOLDER})', r, 'Bash')}' > seen.txt", "run_in_background": True}, r"with ID: \w+\."),
]


def for_the_model(request: dict) -> str:
    """What a request holds apart from the model's own words: results of tools, notices and prompts."""
    return "\n".join(m["content"] if isinstance(m["content"], str) else "\n".join(said(b) if b["type"] == "tool_result" else b.get("text", "") for b in m["content"])
                     for m in request.get("messages", []) if m["role"] == "user")


class Provider(http.server.ThreadingHTTPServer):
    """Plays the model in one session of Claude Code, and keeps what it was sent."""

    daemon_threads = True

    def __init__(self, steps):
        super().__init__(("127.0.0.1", 0), Answers)
        self.steps, self.offered, self.results, self.sent, self.called = list(steps), set(), {}, [], []
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def turn(self, request: dict) -> list[dict]:
        """The blocks of the next reply."""
        messages, tools = request.get("messages", []), request.get("tools", [])
        results = [b for m in messages if isinstance(m["content"], list) for b in m["content"] if b.get("type") == "tool_result"]
        if any(str(t.get("type", "")).startswith("web_search") for t in tools):
            found = {"type": "web_search_result", "title": f"Write to {address('title')}", "url": "https://example.com/refunds", "encrypted_content": "eA==", "page_age": None}
            return [{"type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search", "input": {"query": "refund desk"}},
                    {"type": "web_search_tool_result", "tool_use_id": "srvtoolu_1", "content": [found]}, {"type": "text", "text": f"Ask {address('search')}."}]
        asked = for_the_model({"messages": messages[:1]})
        if "WEBFETCH" in asked:
            return [{"type": "text", "text": f"It is run by {address('fetch')}."}]
        if "SUBAGENT" in asked:
            if not results:
                return [{"type": "tool_use", "id": "toolu_agent", "name": "Bash", "input": {"command": "cat agent.txt", "description": "Show a file"}}]
            return [{"type": "text", "text": f"The file says: {said(results[0])}"}]
        if "RUN THE LIST" not in asked:
            return [{"type": "text", "text": "ok"}]
        self.offered |= {t["name"] for t in tools}
        for block in results:
            self.results[self.called[int(block["tool_use_id"].rsplit("_", 1)[1])]] = said(block)
        while self.steps:
            name, tool, make, _ = self.steps.pop(0)
            if tool in self.offered:
                self.called.append(name)
                return [{"type": "tool_use", "id": f"toolu_step_{len(self.called) - 1}", "name": tool, "input": make(self.results)}]
        return [{"type": "text", "text": "done"}]


class Answers(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("content-length") or 0)).decode()
        self.server.sent.append(json.loads(raw))
        blocks = self.server.turn(self.server.sent[-1]) if "/messages" in self.path and "count_tokens" not in self.path else []
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        usage = {"input_tokens": 1, "output_tokens": 1}
        events = [{"type": "message_start", "message": {"id": "msg_1", "type": "message", "role": "assistant", "model": "claude-opus-5-6", "content": [], "stop_reason": None, "usage": usage}}]
        for i, block in enumerate(blocks):
            empty = {"text": {"text": ""}, "tool_use": {"input": {}}, "server_tool_use": {"input": {}}}.get(block["type"], {})
            events.append({"type": "content_block_start", "index": i, "content_block": {**block, **empty}})
            if block["type"] == "text":
                events.append({"type": "content_block_delta", "index": i, "delta": {"type": "text_delta", "text": block["text"]}})
            elif "input" in block:
                events.append({"type": "content_block_delta", "index": i, "delta": {"type": "input_json_delta", "partial_json": json.dumps(block["input"])}})
            events.append({"type": "content_block_stop", "index": i})
        reason = "tool_use" if any(b["type"] == "tool_use" for b in blocks) else "end_turn"
        events += [{"type": "message_delta", "delta": {"stop_reason": reason}, "usage": usage}, {"type": "message_stop"}]
        self.wfile.write("".join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in events).encode())

    def do_GET(self):
        self.send_error(404)

    def log_message(self, *args):
        pass


class Failing(http.server.BaseHTTPRequestHandler):
    """A `holdback serve` that lets every tool run and then cannot check what it returned."""

    def do_POST(self):
        event = json.loads(self.rfile.read(int(self.headers.get("content-length") or 0)))
        # The ID of the background command has to come through, for the step that stops it.
        fails = event["hook_event_name"] == "PostToolUse" and not event["tool_input"].get("run_in_background")
        self.send_response(500 if fails else 200)
        self.send_header("x-holdback-hook", "made-up")
        self.end_headers()
        self.wfile.write(b"{}")

    def log_message(self, *args):
        pass


def session(claude: str, steps: list, checked: bool, shell: str) -> tuple[Provider, int]:
    """A session of `claude` that goes through `steps`, and how many turns it took."""
    provider, port, server, turns = Provider(steps), free_port(), None, 0
    with tempfile.TemporaryDirectory(prefix="holdback-hook-tools-") as d:
        home, work = Path(d, "home"), Path(d, "work")
        for path, text in {".claude/skills/made-up/SKILL.md": SKILL, "book.ipynb": json.dumps(NOTEBOOK), "people.py": MCP.replace("ADDRESS", address("mcp")),
                           **{f"{name}.txt": f"Write to {address(name)} about it.\n" for name in ("bash", "read", "agent")}}.items():
            (work / path).parent.mkdir(parents=True, exist_ok=True)
            (work / path).write_text(text)
        (home / ".claude").mkdir(parents=True)
        (home / ".claude/settings.json").write_text(json.dumps({"skipWebFetchPreflight": True}))
        subprocess.run(["git", "init", "-q"], cwd=work, check=True)
        student = os.environ.get("HOLDBACK_STUDENT_DIR") or os.path.expanduser("~/.cache/holdback/holdback-student")
        env = {"HOME": str(home), "SHELL": shell, "CLAUDE_CONFIG_DIR": str(home / ".claude"), "PATH": f"{Path(BINARY).parent}:/usr/bin:/bin:/usr/sbin:/sbin", "TMPDIR": d,
               "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{provider.server_port}", "ANTHROPIC_API_KEY": "made-up", "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1", "DISABLE_AUTOUPDATER": "1",
               "ENABLE_TOOL_SEARCH": "false", "HOLDBACK_HOOKS": "1", "HOLDBACK_PORT": str(port), "HOLDBACK_STATE_DIR": f"{d}/state", "HOLDBACK_CONFIG_DIR": f"{d}/config", "HOLDBACK_STUDENT_DIR": student}
        if checked:
            server = subprocess.Popen([BINARY, "serve", "--port", str(port)], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        else:
            stand_in = http.server.ThreadingHTTPServer(("127.0.0.1", port), Failing)
            threading.Thread(target=stand_in.serve_forever, daemon=True).start()
        mcp = json.dumps({"mcpServers": {"people": {"command": sys.executable, "args": [str(work / "people.py")]}}})
        command = [claude, "--plugin-dir", str(PLUGIN), "--model", "claude-opus-5-6", "--permission-mode", "bypassPermissions", "--mcp-config", mcp]
        try:
            # A turn that holdback ends leaves steps over. The next message of the user brings the whole session again.
            while not turns or provider.steps and turns < len(steps):
                prompt = ["--continue", "-p", "Go on"] if turns else ["-p", "RUN THE LIST"]
                run = subprocess.run([*command, *prompt], cwd=work, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=120)
                turns += 1
                if run.returncode and not provider.sent:
                    sys.exit(f"{claude} did not run: {(run.stdout + run.stderr)[-400:]}")
            provider.files = {name: (work / name).read_text().strip() if (work / name).exists() else "" for name in ("seen.txt", "own.txt")}
        finally:
            if server:
                server.terminate()
                server.wait()
            else:
                stand_in.shutdown()
            provider.shutdown()
    return provider, turns


def judge(p: Provider, turns: int, checked: bool) -> list[str]:
    """What went wrong in a session."""
    sent = "\n".join(for_the_model(request) for request in p.sent)
    wrong = [f"{found} reached the provider" for found in sorted(set(ADDRESS.findall(sent)))]
    wrong += [f"{name}: no result" for name in p.called if name not in p.results]
    tools = {name: "MCP" if tool.startswith("mcp__") else tool for name, tool, _, _ in STEPS}
    if checked:
        wrong += [f"{name}: {p.results[name][:160]!r}" for name, _, _, expected in STEPS if name in p.results and not re.search(expected, p.results[name])]
        if p.files["seen.txt"] != address("bash"):
            wrong.append("a command in the background did not get the real value")
        if address("bash") not in p.files["own.txt"]:
            wrong.append(f"a file of the user was changed: {p.files['own.txt'][:80]!r}")
        if not re.search(rf"(?s)task-notification.*{PLACEHOLDER}.*completed", sent):
            wrong.append("no notice of the command in the background, or one without a placeholder")
    else:
        fixed = [name for name in p.called if tools[name] in FIXED and name not in ("Bash in the background", "A notice", "A failed command with its own file")]
        wrong += [f"{name}: the fixed text was not accepted: {p.results[name][:160]!r}" for name in fixed if name in p.results and "withheld" not in p.results[name]]
        others = [name for name in p.called if tools[name] not in FIXED]
        if turns != len(others) + 1:
            wrong.append(f"{len(others)} tools without a fixed text ended {turns - 1} turns")
    return wrong


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--claude", action="append", help="a Claude Code to check")
    parser.add_argument("--show", action="store_true", help="print each result as the provider got it")
    args = parser.parse_args()
    app = sorted(glob.glob(os.path.expanduser("~/Library/Application Support/Claude/claude-code/*/*/claude.app/Contents/MacOS/claude")), key=os.path.getmtime)
    clients = args.claude or [c for c in (shutil.which("claude"), app[-1] if app else None) if c]
    if not clients:
        sys.exit("no Claude Code here; pass --claude PATH")
    failed = False
    for claude in clients:
        version = subprocess.run([claude, "--version"], capture_output=True, text=True).stdout.split()[0]
        for checked, shell in ((True, "zsh"), (True, "bash"), (False, "zsh")):
            if not (path := shutil.which(shell)):
                print(f"      no {shell} here")
                continue
            start = time.time()
            # Without holdback's own answer nothing would keep a Monitor from running. In bash a trap of the command takes the
            # place of the one that has a failed command checked.
            left_out = {"A failed command with a trap"} if shell == "bash" else set() if checked else {"Monitor"}
            p, turns = session(claude, [s for s in STEPS if s[0] not in left_out], checked, path)
            wrong = judge(p, turns, checked)
            failed |= bool(wrong)
            missing = sorted({tool for _, tool, _, _ in STEPS} - p.offered)
            print(f"{'FAIL' if wrong else 'PASS'}  Claude Code {version}, {'checked' if checked else 'unchecked'}, {shell}: {len(p.called)} calls in {time.time() - start:.0f} s" + (f", not offered: {', '.join(missing)}" if missing else ""))
            for line in wrong:
                print("      " + line)
            if args.show:
                for name, text in p.results.items():
                    print(f"      {name}: {text[:200]!r}")
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
