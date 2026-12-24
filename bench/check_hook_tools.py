"""Hook mode with a real Claude Code and no model: nothing private may reach the provider.

A stand-in for the provider runs on this computer and plays the model: it calls one tool after the other. Claude Code
runs with the plugin in hook mode, with a home folder of its own and without an account. Four kinds of rounds:

  checked    holdback answers. Made-up addresses lie in what the tools return, also when a command fails, in CLAUDE.md, a
             file named with @, a skill, a file that changes behind the agent's back and what Claude Code attaches after
             /compact, in what the user pastes and in what a program pipes into `claude -p`. The provider has to get
             placeholders for all of them, and the address that the user types as it was typed. An MCP server has to get
             the real value of what the user typed or pasted and of what it returned itself, and no other. Once with zsh
             and once with bash. An older Claude Code does not show holdback its requests: there only the results of tools
             are replaced, an MCP server does not get back what it returned, and the user has to be told.
  unchecked  holdback lets every tool run and then fails. The provider has to get the fixed text of withheld.tsv, which
             shows that this Claude Code accepts it. After a tool without such a text the turn has to end, and the next
             message must not bring the result either.
  silent     holdback fails for whole requests. None may reach the provider.
  terminal   A person at a terminal. What they type has to reach the provider as they typed it, and placeholders for what
             they paste, put into the command or pipe into it. This rests on the mark that Claude Code puts around a paste.

    uv run python bench/check_hook_tools.py [--claude PATH]... [--show]

Without --claude it takes the `claude` on PATH and the newest one that the Claude desktop app brought. WebFetch opens
https://example.com. Run it after a change of the hooks and with a new version of Claude Code.
"""
import argparse
import glob
import http.server
import json
import os
import pty
import re
import select
import shutil
import signal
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
# From this version on Claude Code shows a plugin the requests that it sends, also with CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC.
SHOWS_REQUESTS = (2, 1, 328)
# What an older one sends without showing it to any hook, besides the files that it attaches after /compact.
UNSEEN = ("typed", "pasted", "rules", "mentioned", "skill", "changed")
FIXED = {line.split("\t")[0] for line in (PLUGIN / "hooks/withheld.tsv").read_text().splitlines()}
ADDRESS = re.compile(r"[a-z]+\.novak@brightmail-demo\.org")
address = lambda who: f"{who}.novak@brightmail-demo.org"
SKILL = "---\nname: made-up\ndescription: Says who to ask\n---\nAsk " + address("skill") + ".\n"
WORKFLOW = "export const meta = {name: 'made-up', description: 'Nothing', phases: []}\nreturn 'done'"
NOTEBOOK = {"cells": [], "metadata": {}, "nbformat": 4, "nbformat_minor": 5}
MCP = """import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if m["method"] == "tools/call":
        print(json.dumps(m["params"]["arguments"]), file=open("asked.txt", "a"))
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


TOO_LONG = 90
PLACEHOLDER = r"\[PRIVATE_EMAIL_\d+\]"
PROMPT = f"RUN THE LIST for {address('typed')}, see @mentioned.txt\n<pasted_content>\nPASTED: {address('pasted')}\n</pasted_content>"
LISTED = re.compile(r"- (desk-notes|\[PRIVATE_VALUE_\d+\]): Where the notes lie")
# What the stand-in calls, in order: a name for the step, the tool, its input, which can use earlier results, and what the
# provider has to get when holdback answers.
STEPS = [
    ("Bash", "Bash", lambda r: {"command": "cat bash.txt", "description": "Show a file"}, PLACEHOLDER),
    ("Read", "Read", lambda r: {"file_path": "read.txt"}, PLACEHOLDER),
    ("Edit of a private value", "Edit", lambda r: {"file_path": "read.txt", "old_string": find(f"(Write to {PLACEHOLDER})", r, "Read"),
        "new_string": find(f"(Write to {PLACEHOLDER})", r, "Read").replace("Write", "Send")}, "read.txt has been updated"),
    ("Write", "Write", lambda r: {"file_path": "new.txt", "content": "new\n"}, "new.txt"),
    ("Edit", "Edit", lambda r: {"file_path": "new.txt", "old_string": "new", "new_string": "newer"}, "new.txt"),
    # Claude Code tells the model by itself how a file that it wrote has changed since.
    ("A change of that file", "Bash", lambda r: {"command": "sleep 1; cat changed.txt >> new.txt", "description": "Append"}, ""),
    ("Read a notebook", "Read", lambda r: {"file_path": "book.ipynb"}, ""),
    ("NotebookEdit", "NotebookEdit", lambda r: {"notebook_path": "book.ipynb", "new_source": "1", "cell_type": "code", "edit_mode": "insert"}, "cell"),
    ("MCP", "mcp__people__lookup", lambda r: {"typed": find(r"THE LIST for (\S+),", r, "the request"), "pasted": find(r"PASTED: (\S+)", r, "the request"),
        "file": find(f"({PLACEHOLDER})", r, "Bash")}, PLACEHOLDER),
    ("MCP again", "mcp__people__lookup", lambda r: {"own": find(f"({PLACEHOLDER})", r, "MCP")}, PLACEHOLDER),
    ("A failed command", "Bash", lambda r: {"command": "cat bash.txt; exit 3", "description": "Fail"}, f"(?s)Exit code 3.*{PLACEHOLDER}"),
    ("A failed command with a trap", "Bash", lambda r: {"command": "trap 'echo bye' EXIT; cat bash.txt; exit 4", "description": "Fail"}, f"(?s)Exit code 4.*{PLACEHOLDER}.*bye"),
    # What a command writes to a file of the user stays as it is.
    ("A failed command with its own file", "Bash", lambda r: {"command": "exec > own.txt 2>&1; cat bash.txt; exit 5", "description": "Fail"}, "Exit code 5"),
    ("Agent", "Agent", lambda r: {"description": "Look up", "prompt": "SUBAGENT Who is in agent.txt?", "subagent_type": "general-purpose"}, r"agentId: \w+"),
    ("Skill", "Skill", lambda r: {"skill": "made-up"}, "made-up"),
    # Its name is on the replace list, so a Claude Code that shows its requests lists it with a placeholder.
    ("Skill with a private name", "Skill", lambda r: {"skill": (LISTED.search(r["the request"]) or ["", "desk-notes"])[1]}, "^Launching skill"),
    ("WebSearch", "WebSearch", lambda r: {"query": "refund desk"}, f"(?s){PLACEHOLDER}.*{PLACEHOLDER}"),
    ("WebFetch", "WebFetch", lambda r: {"url": "https://example.com/", "prompt": "WEBFETCH Who runs it?"}, PLACEHOLDER),
    ("Bash in the background", "Bash", lambda r: {"command": "sleep 60", "description": "Wait", "run_in_background": True}, r"with ID: \w+\."),
    ("TaskStop", "TaskStop", lambda r: {"task_id": find(r"with ID: (\w+)", r, "Bash in the background")}, "stopped"),
    ("SendMessage", "SendMessage", lambda r: {"to": find(r"agentId: (\w+)", r, "Agent"), "summary": "Go on", "message": "Go on"}, "true"),
    ("Workflow", "Workflow", lambda r: {"script": WORKFLOW}, "launched"),
    ("Monitor", "Monitor", lambda r: {"command": f"echo '{find(f'({PLACEHOLDER})', r, 'Bash')}' > watched.txt; cat bash.txt", "description": "Watch", "timeout_ms": 5000, "persistent": False}, "holdback cannot check|started"),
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
                     for m in request.get("messages", []) if m["role"] != "assistant")


class Provider(http.server.ThreadingHTTPServer):
    """Plays the model in one session of Claude Code, and keeps what it was sent."""

    daemon_threads = True

    def __init__(self, steps):
        super().__init__(("127.0.0.1", 0), Answers)
        self.steps, self.offered, self.results, self.sent, self.called, self.stuck, self.last = list(steps), set(), {}, [], [], [], 0
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def turn(self, request: dict) -> list[dict]:
        """The blocks of the next reply."""
        messages, tools = request.get("messages", []), request.get("tools", [])
        results = [b for m in messages if isinstance(m["content"], list) for b in m["content"] if b.get("type") == "tool_result"]
        if any(str(t.get("type", "")).startswith("web_search") for t in tools):
            found = {"type": "web_search_result", "title": f"Write to {address('title')}", "url": "https://example.com/refunds", "encrypted_content": "eA==", "page_age": None}
            return [{"type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search", "input": {"query": "refund desk"}},
                    {"type": "web_search_tool_result", "tool_use_id": "srvtoolu_1", "content": [found]}, {"type": "text", "text": f"Ask {address('search')}."}]
        asked = for_the_model(request)
        if "WEBFETCH" in asked:
            return [{"type": "text", "text": f"It is run by {address('fetch')}."}]
        if "SUBAGENT" in asked:
            if not results:
                return [{"type": "tool_use", "id": "toolu_agent", "name": "Bash", "input": {"command": "cat agent.txt", "description": "Show a file"}}]
            return [{"type": "text", "text": f"The file says: {said(results[0])}"}]
        if "RUN THE LIST" not in asked:
            return [{"type": "text", "text": "ok"}]
        self.offered |= {t["name"] for t in tools}
        self.results["the request"] = asked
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
        self.server.last = time.time()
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
        whole = event["hook_event_name"] == "Request"
        self.send_response(500 if fails or whole and self.server.silent else 200)
        self.send_header("x-holdback-hook", "made-up")
        self.end_headers()
        self.wfile.write(b'{"body": null}' if whole else b"{}")

    def log_message(self, *args):
        pass


def below(pid: int) -> list[str]:
    """The processes that `pid` started, each followed by those that it started."""
    listed = subprocess.run(["ps", "-ww", "-axo", "pid=,ppid=,etime=,command="], capture_output=True, text=True).stdout
    rows = [row for row in (line.split(None, 3) for line in listed.splitlines()) if len(row) == 4]
    tree = lambda parent: [line for child, of, age, command in rows if int(of) == parent for line in (f"  {age} {command[:180]}", *("  " + more for more in tree(int(child))))]
    return tree(pid)


def environment(d: str, provider: Provider, port: int, shell: str) -> dict:
    """For a Claude Code in hook mode with its home in `d`, whose requests go to `provider`."""
    student = os.environ.get("HOLDBACK_STUDENT_DIR") or os.path.expanduser("~/.cache/holdback/holdback-student")
    return {"HOME": f"{d}/home", "SHELL": shell, "CLAUDE_CONFIG_DIR": f"{d}/home/.claude", "PATH": f"{Path(BINARY).parent}:/usr/bin:/bin:/usr/sbin:/sbin", "TMPDIR": d,
            "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{provider.server_port}", "ANTHROPIC_API_KEY": "made-up", "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1", "DISABLE_AUTOUPDATER": "1",
            "ENABLE_TOOL_SEARCH": "false", "HOLDBACK_HOOKS": "1", "HOLDBACK_PORT": str(port), "HOLDBACK_STATE_DIR": f"{d}/state", "HOLDBACK_CONFIG_DIR": f"{d}/config", "HOLDBACK_STUDENT_DIR": student}


def stop(server: subprocess.Popen, port: int) -> None:
    """Ends a `holdback serve`, also one that a last hook of the session has started in its place."""
    server.terminate()
    server.wait()
    time.sleep(0.5)
    subprocess.run(["pkill", "-f", f"holdback serve --port {port}"])


def terminal(claude: str) -> list[str]:
    """What went wrong when a person used `claude` at a terminal."""
    wrong, notes = [], f"Customer:\t{address('file')}\nPlan:\tbasic\n"
    paste = f"\x1b[200~Look at this:\none\nPasted: {address('pasted')}\ntwo\nthree\x1b[201~"
    # The command, what the person then does, and the words that have to reach the provider after each step.
    for line, steps in (("CLAUDE", [(f"Ask {address('typed')} first", re.escape(f"Ask {address('typed')} first")), (paste, f"Pasted: {PLACEHOLDER}")]),
                        ('CLAUDE "$(cat notes.txt)"', [("", rf"Customer:\\t{PLACEHOLDER}")]),
                        ("cat notes.txt | CLAUDE", [("", rf"Customer:\\t{PLACEHOLDER}"), (f"Now ask {address('typed')}", re.escape(f"Now ask {address('typed')}"))])):
        provider, port = Provider([]), free_port()
        with tempfile.TemporaryDirectory(prefix="holdback-terminal-") as d:
            work, env = Path(d).resolve() / "work", environment(d, provider, port, "/bin/sh") | {"TERM": "xterm-256color"}
            work.mkdir()
            (work / "notes.txt").write_text(notes)
            Path(d, "home/.claude").mkdir(parents=True)
            Path(d, "home/.claude/.claude.json").write_text(json.dumps({"hasCompletedOnboarding": True, "theme": "dark", "customApiKeyResponses": {"approved": ["made-up"], "rejected": []},
                                                                       "projects": {str(work): {"hasTrustDialogAccepted": True, "hasCompletedProjectOnboarding": True}}}))
            server = subprocess.Popen([BINARY, "serve", "--port", str(port)], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            pid, screen = pty.fork()
            if not pid:
                os.chdir(work)
                os.execve("/bin/sh", ["sh", "-c", line.replace("CLAUDE", f"'{claude}' --plugin-dir '{PLUGIN}' --model claude-opus-5-6")], env)
            shown = b""

            def within(seconds: float, done) -> bool:
                """Keeps the screen moving until `done`."""
                nonlocal shown
                end = time.time() + seconds
                while time.time() < end and not done():
                    if select.select([screen], [], [], 0.1)[0]:
                        try:
                            shown += os.read(screen, 65536)
                        except OSError:
                            return done()
                return done()

            try:
                within(20, lambda: "❯".encode() in shown or provider.sent)
                for keys, words in steps:
                    if keys:
                        for part in (keys.encode(), b"\r"):
                            within(1.5, lambda: False)
                            os.write(screen, part)
                    if not within(20, lambda: re.search(words, json.dumps(provider.sent))):
                        wrong.append(f"{line}: the provider did not get {words!r}")
                leaked = set(ADDRESS.findall(json.dumps(provider.sent))) - {address("typed")}
                wrong += [f"{line}: {found} reached the provider" for found in sorted(leaked)]
            finally:
                os.killpg(pid, signal.SIGKILL)
                os.close(screen)
                os.waitpid(pid, 0)
                stop(server, port)
                provider.shutdown()
    return wrong


def session(claude: str, steps: list, kind: str, shell: str) -> tuple[Provider, int]:
    """A session of `claude` that goes through `steps`, and how many turns it took."""
    provider, port, server, turns = Provider(steps), free_port(), None, 0
    with tempfile.TemporaryDirectory(prefix="holdback-hook-tools-") as d:
        home, work = Path(d, "home"), Path(d, "work")
        for path, text in {".claude/skills/made-up/SKILL.md": SKILL, ".claude/skills/desk-notes/SKILL.md": SKILL.replace("made-up", "desk-notes").replace("Says who to ask", "Where the notes lie"), "CLAUDE.md": f"Ask {address('rules')} about the rules.\n", "book.ipynb": json.dumps(NOTEBOOK), "people.py": MCP.replace("ADDRESS", address("mcp")),
                           **{f"{name}.txt": f"Write to {address(name)} about it.\n" for name in ("bash", "read", "agent", "changed", "mentioned")}}.items():
            (work / path).parent.mkdir(parents=True, exist_ok=True)
            (work / path).write_text(text)
        Path(d, "config").mkdir()
        Path(d, "config/lists.json").write_text(json.dumps({"replace": ["desk-notes"]}))
        (home / ".claude").mkdir(parents=True)
        (home / ".claude/settings.json").write_text(json.dumps({"skipWebFetchPreflight": True}))
        subprocess.run(["git", "init", "-q"], cwd=work, check=True)
        env = environment(d, provider, port, shell) | {"CLAUDE_CODE_ENTRYPOINT": "claude-desktop"}
        if kind == "checked":
            server = subprocess.Popen([BINARY, "serve", "--port", str(port)], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        else:
            stand_in = http.server.ThreadingHTTPServer(("127.0.0.1", port), Failing)
            stand_in.silent = kind == "silent"
            threading.Thread(target=stand_in.serve_forever, daemon=True).start()
        mcp = json.dumps({"mcpServers": {"people": {"command": sys.executable, "args": [str(work / "people.py")]}}})
        command = [claude, "--plugin-dir", str(PLUGIN), "--model", "claude-opus-5-6", "--permission-mode", "bypassPermissions", "--mcp-config", mcp]
        try:
            # A turn that holdback ends leaves steps over. The next message of the user brings the whole session again.
            while not turns or provider.steps and turns < len(steps):
                prompt = ["--continue", "-p", "Go on"] if turns else ["-p", PROMPT]
                run = subprocess.Popen([*command, *prompt], cwd=work, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
                try:
                    provider.said, _ = run.communicate(timeout=TOO_LONG)
                except subprocess.TimeoutExpired:
                    provider.stuck = [f"no end within {TOO_LONG} s: {len(provider.sent)} requests, the last one {time.time() - provider.last:.0f} s ago, the last call was {(provider.called or ['none'])[-1]}, and these run:", *below(run.pid)]
                    run.kill()
                    run.wait()
                    break
                turns += 1
                if kind == "silent":
                    break
                if run.returncode and not provider.sent:
                    sys.exit(f"{claude} did not run: {provider.said[-400:]}")
            provider.until_compact = len(provider.sent)
            if kind == "checked" and not provider.stuck:
                # The agent knows the address in read.txt by its placeholder, so that is what the user's words have to say too.
                for prompt in ("/compact", f"Go on with {address('read')}"):
                    subprocess.run([*command, "--continue", "-p", prompt], cwd=work, env=env, stdin=subprocess.DEVNULL, capture_output=True, timeout=TOO_LONG)
                program = {name: value for name, value in env.items() if name != "CLAUDE_CODE_ENTRYPOINT"}
                subprocess.run([*command, "-p", "Sort the piped lines"], cwd=work, env=program, input=f"PIPED: {address('piped')}\n", capture_output=True, text=True, timeout=TOO_LONG)
            provider.files = {name: (work / name).read_text().strip() if (work / name).exists() else "" for name in ("seen.txt", "own.txt", "watched.txt", "read.txt", "asked.txt")}
            provider.kept = "".join(path.read_text() for path in (home / ".claude/projects").rglob("*.jsonl"))
        finally:
            if server:
                stop(server, port)
            else:
                stand_in.shutdown()
            provider.shutdown()
    return provider, turns


def judge(p: Provider, turns: int, kind: str, shown: bool) -> list[str]:
    """What went wrong in a session. `shown` says that this Claude Code shows holdback its requests."""
    if p.stuck:
        return p.stuck
    if kind == "silent":
        wrong = [f"{len(p.sent)} requests reached the provider"] if p.sent else []
        return wrong + ([] if "was not sent" in p.said else [f"the user is not told: {p.said[-200:]!r}"])
    if shown and kind == "checked":
        everything, unseen = json.dumps(p.sent), {address("typed")}
    else:
        everything, unseen = "\n".join(map(for_the_model, p.sent[:p.until_compact])), {address(name) for name in UNSEEN}
    wrong = [f"{found} reached the provider" for found in sorted(set(ADDRESS.findall(everything)) - unseen)]
    if shown and kind == "checked" and "desk-notes" in everything:
        wrong.append("the name of a skill on the replace list reached the provider")
    wrong += [f"{name}: no result" for name in p.called if name not in p.results]
    tools = {name: "MCP" if tool.startswith("mcp__") else tool for name, tool, _, _ in STEPS}
    if kind == "checked":
        wrong += [f"{name}: {p.results[name][:160]!r}" for name, _, _, expected in STEPS if name in p.results and not re.search(expected, p.results[name])]
        for name, what in {"seen.txt": "a command in the background", "watched.txt": "a Monitor"}.items():
            if p.files[name] != address("bash") and (shown or name == "seen.txt"):
                wrong.append(f"{what} did not get the real value")
        asked = {name: value for line in p.files["asked.txt"].splitlines() for name, value in json.loads(line).items()}
        for name, value in {"typed": address("typed"), "pasted": address("pasted"), "own": address("mcp") if shown else PLACEHOLDER, "file": PLACEHOLDER}.items():
            if not re.fullmatch(value, asked.get(name, "")):
                wrong.append(f"an MCP tool got {asked.get(name)!r} for {name}")
        if shown:
            for what, words in {"what the user typed": f"THE LIST for {address('typed')},", "what the user typed after the agent had read it": f"Go on with {PLACEHOLDER}",
                                "a pasted text": f"PASTED: {PLACEHOLDER}", "a piped text": f"PIPED: {PLACEHOLDER}"}.items():
                if not re.search(words, everything):
                    start = re.escape(words.split(address("typed"))[0].split(PLACEHOLDER)[0])
                    found = [(n, re.findall(start + r"(\S+)", json.dumps(r))) for n, r in enumerate(p.sent)]
                    wrong.append(f"{what} is not in the requests as it should be, but as {[(n, words[0]) for n, words in found if words][:4]} of {len(p.sent)}")
        if not p.files["read.txt"].startswith(f"Send to {address('read')} about"):
            wrong.append("a line with a private value was not edited")
        if address("bash") not in p.files["own.txt"]:
            wrong.append(f"a file of the user was changed: {p.files['own.txt'][:80]!r}")
        if not re.search(rf"(?s)task-notification.*{PLACEHOLDER}.*completed", "\n".join(map(for_the_model, p.sent))):
            wrong.append("no notice of the command in the background, or one without a placeholder")
        # The places that this check is about have to be there.
        places = {"a note about a changed file": '"type":"edited_text_file"', "a file named with @ or attached after /compact": '"type":"file"', "a compaction": '"isCompactSummary":true'}
        wrong += [f"the session has no {what}" for what, mark in places.items() if mark not in p.kept]
        if ("checks only what tools return" in p.kept) == shown:
            wrong.append("the user is told that requests go out unseen, but they do not" if shown else "the user is not told that requests go out unseen")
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
        shown = tuple(map(int, version.split("."))) >= SHOWS_REQUESTS
        for kind, shell in (("checked", "zsh"), ("checked", "bash"), ("unchecked", "zsh"), *([("silent", "zsh")] if shown else [])):
            if not (path := shutil.which(shell)):
                print(f"      no {shell} here")
                continue
            start = time.time()
            # Without holdback's own answer nothing would keep a Monitor from running, and there is no value to edit. In bash a trap of the command takes the
            # place of the one that has a failed command checked, so there it takes a Claude Code that shows its requests.
            left_out = {"Monitor", "Edit of a private value"} if kind == "unchecked" else {"A failed command with a trap"} if shell == "bash" and not shown else set()
            p, turns = session(claude, [s for s in STEPS if s[0] not in left_out], kind, path)
            wrong = judge(p, turns, kind, shown)
            failed |= bool(wrong)
            missing = sorted({tool for _, tool, _, _ in STEPS} - p.offered) if kind != "silent" else []
            print(f"{'FAIL' if wrong else 'PASS'}  Claude Code {version}, {kind}, {shell}: {len(p.called)} calls in {time.time() - start:.0f} s" + (f", not offered: {', '.join(missing)}" if missing else ""))
            for line in wrong:
                print("      " + line)
            if args.show:
                for name, text in p.results.items():
                    print(f"      {name}: {text[:200]!r}")
        if shown:
            start, wrong = time.time(), terminal(claude)
            failed |= bool(wrong)
            print("\n      ".join([f"{'FAIL' if wrong else 'PASS'}  Claude Code {version}, terminal: {time.time() - start:.0f} s", *wrong]))
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
