"""Writes the records of made-up agent sessions as Claude Code, Codex and OpenCode keep them.

Each class takes the same calls, one for each thing that happens in a session, so a benchmark can tell one story to
all three. `clock` gives the time of each record in seconds since 1970. `run` and `slow` take what runs the command and
returns its exit status and output, and call it between the record of the call and that of its result.
"""
from __future__ import annotations

import json
import sqlite3
from collections.abc import Callable
from datetime import datetime, timezone
from pathlib import Path

Do = Callable[[], tuple[int, str]]


def stamp(at: float) -> str:
    return datetime.fromtimestamp(at, timezone.utc).isoformat(timespec="milliseconds").replace("+00:00", "Z")


class Claude:
    """A `.jsonl` of Claude Code. A subagent keeps one of its own."""

    name = "claude"

    def __init__(self, root: Path, home: Path, clock: Callable[[], float]):
        self.root, self.clock, self.calls = root, clock, 0
        self.path = home / "session.jsonl"
        self.rows: list[dict] = []
        self.side: dict = {}
        self.boss: Claude | None = None

    def row(self, kind: str, **more) -> None:
        self.rows.append({"parentUuid": None, "isSidechain": False, "userType": "external", "cwd": str(self.root), "sessionId": "s1", "version": "2.1.0",
                          "gitBranch": "main", "type": kind, "uuid": f"u{len(self.rows)}", "timestamp": stamp(self.clock()), **more, **self.side})

    def said(self, block: dict, stop: str | None = None) -> None:
        self.row("assistant", message={"id": f"msg_{len(self.rows)}", "type": "message", "role": "assistant", "model": "claude-made-up", "stop_reason": stop,
                                       "content": [block], "usage": {"input_tokens": 9, "output_tokens": 9}})

    def user(self, text: str) -> None:
        self.row("user", message={"role": "user", "content": text})

    def note(self, text: str) -> None:
        self.said({"type": "text", "text": text})

    def says(self, text: str) -> None:
        self.said({"type": "text", "text": text}, "end_turn")

    def begin(self, tool: str, given: dict) -> str:
        self.calls += 1
        call = f"toolu_{self.side.get('agentId', '')}{self.calls:03}"
        self.said({"type": "tool_use", "id": call, "name": tool, "input": given}, "tool_use")
        return call

    def end(self, call: str, text: str, failed: bool = False, **result) -> None:
        self.row("user", message={"role": "user", "content": [{"type": "tool_result", "tool_use_id": call, "content": text, "is_error": failed}]}, **result)

    def call(self, tool: str, given: dict, text: str, failed: bool = False, **result) -> None:
        self.end(self.begin(tool, given), text, failed, **result)

    def look(self, rel: str, text: str) -> None:
        numbered = "\n".join(f"{i:6}\t{line}" for i, line in enumerate(text.splitlines(), 1))
        self.call("Read", {"file_path": str(self.root / rel)}, numbered)

    def edit(self, rel: str, old: str, new: str) -> None:
        self.call("Edit", {"file_path": str(self.root / rel), "old_string": old, "new_string": new}, f"The file {self.root / rel} has been updated.")

    def create(self, rel: str, text: str) -> None:
        self.call("Write", {"file_path": str(self.root / rel), "content": text}, f"File created successfully at: {self.root / rel}")

    def run(self, cmd: str, do: Do) -> tuple[int, str]:
        call = self.begin("Bash", {"command": cmd, "description": "Run it"})
        code, out = do()
        self.end(call, f"Exit code {code}\n{out}" if code else out, code != 0, toolUseResult={"stdout": out, "stderr": "", "interrupted": False, "isImage": False})
        return code, out

    def refused(self, cmd: str) -> None:
        self.call("Bash", {"command": cmd}, "The user doesn't want to proceed with this tool use. The tool use was rejected.", True, toolUseResult="User rejected tool use")

    def slow(self, cmd: str, do: Do, log: Path) -> tuple[int, str]:
        """In the background, with a note at the end and a look at what it printed."""
        call = self.begin("Bash", {"command": cmd, "run_in_background": True})
        self.end(call, f"Command running in background with ID: b1. Output is being written to: {log}. You will be notified when it completes.",
                 toolUseResult={"stdout": "", "stderr": "", "backgroundTaskId": "b1"})
        self.note("It runs. I'll look at the output when it is done.")
        code, out = do()
        log.write_text(out)
        how = f"completed (exit code {code})" if code == 0 else f"failed with exit code {code}"
        self.row("queue-operation", operation="enqueue", content=f"<task-notification>\n<task-id>b1</task-id>\n<tool-use-id>{call}</tool-use-id>\n<output-file>{log}</output-file>\n"
                 f"<status>{'completed' if code == 0 else 'failed'}</status>\n<summary>Background command \"Run it\" {how}</summary>\n</task-notification>")
        self.call("Bash", {"command": f"cat {log}"}, out)
        return code, out

    def plan(self, steps: list[tuple[str, str]]) -> None:
        self.call("TodoWrite", {"todos": [{"content": text, "activeForm": text, "status": state} for text, state in steps]}, "Todos have been modified successfully.")

    def noise(self) -> None:
        """Records that say nothing about the work, one of a kind that nobody knows yet."""
        self.row("attachment", attachment={"type": "todo_reminder", "content": [], "itemCount": 0})
        self.row("system", subtype="turn_duration", durationMs=5120)
        self.row("weather-report", content={"sky": "blue", "exit_code": 1, "text": "test result: FAILED. 0 passed; 9 failed"})

    def compact(self) -> None:
        self.row("system", subtype="compact_boundary", content="Conversation compacted")
        self.row("user", isCompactSummary=True, message={"role": "user", "content": "This session is being continued from a previous conversation. All tests pass so far."})

    def helper(self) -> "Claude":
        """A subagent that goes on with the work. `join` ends it."""
        self.calls += 1
        call = f"toolu_{self.calls:03}"
        self.said({"type": "tool_use", "id": call, "name": "Agent", "input": {"description": "Do the work", "prompt": "Do the work", "run_in_background": True}}, "tool_use")
        self.row("user", message={"role": "user", "content": [{"type": "tool_result", "tool_use_id": call, "content": "Launched."}]},
                 toolUseResult={"isAsync": True, "status": "async_launched", "agentId": "a1"})
        other = Claude(self.root, self.path.parent, self.clock)
        other.path = self.path.with_suffix("") / "subagents" / "agent-a1.jsonl"
        other.side, other.boss, other.call_id = {"isSidechain": True, "agentId": "a1"}, self, call
        other.user("Do the work")
        return other

    def join(self) -> "Claude":
        self.says("Done.")
        self.save()
        self.path.with_suffix(".meta.json").write_text(json.dumps({"agentType": "general-purpose", "description": "Do the work", "toolUseId": self.call_id}))
        self.boss.row("queue-operation", operation="enqueue", content=f"<task-notification>\n<task-id>a1</task-id>\n<tool-use-id>{self.call_id}</tool-use-id>\n<status>completed</status>\n</task-notification>")
        return self.boss

    def save(self) -> str:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.path.write_text("".join(json.dumps(r) + "\n" for r in self.rows))
        return str(self.path)


class Codex:
    """A rollout file of Codex. `shell` is the tool that runs commands, which has had several names."""

    name = "codex"

    def __init__(self, root: Path, home: Path, clock: Callable[[], float], shell: str = "exec_command"):
        self.root, self.clock, self.shell, self.calls, self.turn = root, clock, shell, 0, 0
        self.path = home / "rollout-2026-01-01T00-00-00-s1.jsonl"
        self.rows: list[dict] = []
        self.row("session_meta", id="s1", cwd=str(root), originator="codex_cli_rs", cli_version="0.98.0", source="cli")

    def row(self, kind: str, **payload) -> None:
        self.rows.append({"timestamp": stamp(self.clock()), "type": kind, "payload": payload})

    def user(self, text: str) -> None:
        self.turn += 1
        self.row("event_msg", type="task_started", turn_id=f"t{self.turn}")
        self.row("turn_context", cwd=str(self.root), approval_policy="on-request", model="made-up")
        self.row("response_item", type="message", role="user", content=[{"type": "input_text", "text": text}])
        self.row("event_msg", type="user_message", message=text)

    def note(self, text: str) -> None:
        self.row("event_msg", type="agent_message", message=text)
        self.row("response_item", type="message", role="assistant", content=[{"type": "output_text", "text": text}])

    def says(self, text: str) -> None:
        self.note(text)
        self.row("event_msg", type="task_complete", turn_id=f"t{self.turn}", last_agent_message=text)

    def begin(self, kind: str, tool: str, given: str) -> None:
        self.calls += 1
        self.row("response_item", type=kind, name=tool, call_id=f"call_{self.calls:03}", **{"input" if kind == "custom_tool_call" else "arguments": given})

    def end(self, kind: str, out) -> None:
        self.row("response_item", type=f"{kind}_output", call_id=f"call_{self.calls:03}", output=out)

    def call(self, kind: str, tool: str, given: str, out) -> None:
        self.begin(kind, tool, given)
        self.end(kind, out)

    def look(self, rel: str, text: str) -> None:
        self.run(f"sed -n 1,80p {rel}", lambda: (0, text))

    def patch(self, body: str) -> None:
        text = f"*** Begin Patch\n{body}\n*** End Patch"
        if self.shell == "exec":
            self.call("custom_tool_call", "exec", f"text(await tools.apply_patch(`{text}`))", [{"type": "input_text", "text": "Script completed\nOutput:\nSuccess"}])
        else:
            self.call("custom_tool_call", "apply_patch", text, "Exit code: 0\nWall time: 0 seconds\nOutput:\nSuccess. Updated the following files.\n")

    def edit(self, rel: str, old: str, new: str) -> None:
        rows = [f"-{line}" for line in old.splitlines()] + [f"+{line}" for line in new.splitlines()]
        self.patch(f"*** Update File: {rel}\n@@\n" + "\n".join(rows))

    def create(self, rel: str, text: str) -> None:
        self.patch(f"*** Add File: {rel}\n" + "\n".join(f"+{line}" for line in text.splitlines()))

    def run(self, cmd: str, do: Do) -> tuple[int, str]:
        kind, given = "function_call", {"cmd": cmd, "workdir": str(self.root), "yield_time_ms": 10000}
        if self.shell == "shell_command":
            given = {"command": cmd, "workdir": str(self.root), "timeout_ms": 120000}
        elif self.shell == "shell":
            given = {"command": ["bash", "-lc", cmd], "workdir": str(self.root)}
        elif self.shell == "exec":
            kind, given = "custom_tool_call", f"text(await tools.exec_command({{cmd: {json.dumps(cmd)}}}))"
        self.begin(kind, self.shell, given if isinstance(given, str) else json.dumps(given))
        code, out = do()
        self.end(kind, {
            "exec_command": f"Chunk ID: 1a2b3c\nWall time: 0.4210 seconds\nProcess exited with code {code}\nOriginal token count: {len(out) // 4}\nOutput:\n{out}",
            "shell_command": f"Exit code: {code}\nWall time: 0.4 seconds\nOutput:\n{out}",
            "shell": json.dumps({"output": out, "metadata": {"exit_code": code, "duration_seconds": 0.4}}),
            "exec": [{"type": "input_text", "text": "Script completed\nOutput:\n" + json.dumps({"chunk_id": f"c{self.calls}", "exit_code": code, "output": out})}],
        }[self.shell])
        return code, out

    def refused(self, cmd: str) -> None:
        self.call("function_call", "exec_command", json.dumps({"cmd": cmd, "workdir": str(self.root)}), "exec_command failed: rejected by user approval settings")

    def slow(self, cmd: str, do: Do, log: Path) -> tuple[int, str]:
        """It outlasts the call, and a later one reads the rest."""
        self.begin("function_call", "exec_command", json.dumps({"cmd": cmd, "workdir": str(self.root), "yield_time_ms": 10000}))
        code, out = do()
        half = len(out) // 2
        head = "Chunk ID: 1a2b3c\nWall time: 10.0 seconds\n"
        self.end("function_call", f"{head}Process running with session ID 4711\nOutput:\n{out[:half]}")
        self.call("function_call", "write_stdin", json.dumps({"session_id": 4711, "chars": "", "yield_time_ms": 60000}), f"{head}Process exited with code {code}\nOutput:\n{out[half:]}")
        return code, out

    def plan(self, steps: list[tuple[str, str]]) -> None:
        self.call("function_call", "update_plan", json.dumps({"plan": [{"step": text, "status": state} for text, state in steps]}), "Plan updated")

    def noise(self) -> None:
        self.row("event_msg", type="token_count", info={"total_token_usage": {"input_tokens": 9}})
        self.row("response_item", type="reasoning", summary=[], encrypted_content="x")
        self.row("weather_report", sky="blue", exit_code=1, output="test result: FAILED. 0 passed; 9 failed")

    def compact(self) -> None:
        self.row("compacted", message="All tests pass so far.")
        self.row("event_msg", type="context_compacted")

    def save(self) -> str:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.path.write_text("".join(json.dumps(r) + "\n" for r in self.rows))
        return str(self.path)


class OpenCode:
    """OpenCode's SQLite database, with one message for each turn of the agent."""

    name = "opencode"

    def __init__(self, root: Path, home: Path, clock: Callable[[], float]):
        self.root, self.clock, self.calls = root, clock, 0
        self.path = home / "opencode.db"
        self.rows: list[tuple[str, dict]] = []

    def at(self) -> dict:
        ms = int(self.clock() * 1000)
        return {"created": ms, "completed": ms}

    def turn(self) -> list[dict]:
        if not self.rows or self.rows[-1][0] != "assistant":
            self.rows.append(("assistant", {"time": self.at(), "content": []}))
        return self.rows[-1][1]["content"]

    def block(self, **block) -> None:
        self.turn().append(block)

    def user(self, text: str) -> None:
        self.rows.append(("user", {"text": text, "time": self.at()}))

    def note(self, text: str) -> None:
        self.block(type="text", text=text)

    says = note

    def begin(self, tool: str, given: dict) -> dict:
        self.calls += 1
        blocks, at = self.turn(), self.at()["created"]
        blocks.append({"type": "tool", "id": f"t{self.calls}", "name": tool, "time": {"created": at, "ran": at}, "state": {"input": given}})
        return blocks[-1]

    def end(self, block: dict, text: str, status: str = "completed", **meta) -> None:
        block["time"]["completed"] = self.rows[-1][1]["time"]["completed"] = self.at()["completed"]
        block["state"].update(status=status, metadata=meta, content=text)

    def call(self, tool: str, given: dict, text: str, status: str = "completed", **meta) -> None:
        self.end(self.begin(tool, given), text, status, **meta)

    def look(self, rel: str, text: str) -> None:
        self.call("read", {"path": rel}, text)

    def edit(self, rel: str, old: str, new: str) -> None:
        self.call("edit", {"path": rel, "oldString": old, "newString": new}, "Edit applied successfully.")

    def create(self, rel: str, text: str) -> None:
        self.call("write", {"path": rel, "content": text}, "Wrote file successfully.")

    def run(self, cmd: str, do: Do) -> tuple[int, str]:
        block = self.begin("bash", {"command": cmd, "description": "Run it"})
        code, out = do()
        self.end(block, out, exit=code, truncated=False)
        return code, out

    def refused(self, cmd: str) -> None:
        self.call("bash", {"command": cmd}, "", "error")
        self.rows[-1][1]["content"][-1]["state"]["error"] = "The user rejected permission to use this specific tool call."

    def slow(self, cmd: str, do: Do, log: Path) -> tuple[int, str]:
        return self.run(cmd, do)

    def plan(self, steps: list[tuple[str, str]]) -> None:
        self.call("todowrite", {"todos": [{"content": text, "status": state, "priority": "medium"} for text, state in steps]}, "[]")

    def noise(self) -> None:
        self.block(type="reasoning", text="Thinking it over.")
        self.block(type="step-finish", reason="tool-calls", tokens={"input": 9, "output": 9})

    def compact(self) -> None:
        self.rows.append(("compaction", {"time": self.at(), "summary": "All tests pass so far."}))

    def save(self) -> str:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        con = sqlite3.connect(self.path)
        con.execute("CREATE TABLE session_v2 (id TEXT, directory TEXT, title TEXT, time_updated INTEGER, time_compacting INTEGER)")
        con.execute("CREATE TABLE session_message (session_id TEXT, seq INTEGER, type TEXT, data TEXT)")
        con.execute("INSERT INTO session_v2 VALUES ('ses_1', ?, 'Do the work', ?, 0)", (str(self.root), int(self.clock() * 1000)))
        con.executemany("INSERT INTO session_message VALUES ('ses_1', ?, ?, ?)", [(i, kind, json.dumps(data)) for i, (kind, data) in enumerate(self.rows)])
        con.commit()
        con.close()
        return f"{self.path}#ses_1"


CLIENTS = (Claude, Codex, OpenCode)
