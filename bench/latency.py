"""What holdback costs an agent in time and memory: the proxy between a client and its provider, and the hooks of the
Claude Code plugin. All inputs are made up, nothing leaves this computer, and no model answers.

  python3 bench/latency.py                        this build
  python3 bench/latency.py --bin OLD --bin NEW    two programs side by side, on the same inputs in turn
  python3 bench/latency.py --check                fail when a limit below is passed, or when the last program is slower
                                                  than the first

A local server stands in for the provider and answers every request with the same short stream. A request goes straight to
it and through `holdback serve`, and the difference counts. A hook event goes through the plugin's own script, as it does in
Claude Code. A refused request or a changed reply is an error, so it never counts as fast. The detector must already be on
this computer. Each program gets a home, state and lists of its own.
"""
from __future__ import annotations

import argparse
import http.client
import http.server
import json
import os
import random
import re
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
PLUGIN = REPO / "plugins/claude-code"
DEFAULT_BIN = os.environ.get("HOLDBACK_BIN", str(REPO / "rust/holdback/target/release/holdback"))
DETECTOR_ENV = ("HOLDBACK_DETECTOR", "HOLDBACK_STUDENT_DIR", "HOLDBACK_MODEL_DIR")

# What is measured, in the order of the table: how it reads, and its unit. Times are medians.
ROWS = {
    "start": ("From the command to an answer", "ms"),
    "idle": ("Memory after the first message", "MB"),
    "short": ("Message of 900 characters", "ms"),
    "resent": ("The same message again", "ms"),
    "line": ("13 KB of code with one line changed", "ms"),
    "long": ("48 KB of new code", "ms"),
    "uri": ("Data URI of 100 KB beside an email address", "ms"),
    "pictures": ("Request with 5 MB of pictures", "ms"),
    "history": ("Conversation of 1,100 turns, first request", "ms"),
    "turn": ("Its next turn", "ms"),
    "again": ("The same request again", "ms"),
    "hook_known": ("Hook: output seen before", "ms"),
    "hook_short": ("Hook: 900 characters of new output", "ms"),
    "hook_code": ("Hook: 12 KB of new code", "ms"),
    "hook_chinese": ("Hook: 12 KB of new Chinese text", "ms"),
    "hook_edit": ("Hook: edit with 60 changed lines", "ms"),
    "hook_request": ("Hook: next request of the 1,100 turns", "ms"),
    "clients": ("Four clients with new messages, requests per second", ""),
    "beside": ("Message while another session reads 48 KB at a time", "ms"),
    "beside_95": ("The same, 95 of 100 within", "ms"),
    "reader": ("One turn of that other session", "ms"),
    "cpu": ("Processor time of all this", "s"),
    "memory": ("Memory after all this", "MB"),
}

# What `--check` lets pass. How long something takes depends on the computer, so these compare times of the same run:
# the first may take at most this many times the second.
SHARES = [
    ("hook_edit", 4, "hook_short", "many short texts are looked at together"),
    ("again", 0.015, "history", "a conversation that comes again is not looked at again"),
    ("hook_request", 0.04, "history", "what a tool returned is looked at once"),
    ("beside_95", 0.3, "reader", "a long text holds up no other session"),
]
MOST = {"idle": 50, "memory": 120, "resent": 10}
# The last program against the first: on a busy computer the same program differs by this much.
SLOWER, SLACK_MS = 1.4, 3


def over(all_got: list[dict]) -> list[str]:
    """What the last program does worse than `--check` allows, one line each."""
    got, first = all_got[-1], all_got[0]
    out = [f"{ROWS[a][0]}: {got[a]:.1f} ms, more than {most:g} of \"{ROWS[b][0]}\" ({got[b]:.1f} ms). {why.capitalize()}."
           for a, most, b, why in SHARES if got[a] > most * got[b]]
    out += [f"{ROWS[k][0]}: {got[k]:.0f} {ROWS[k][1]}, over {most} {ROWS[k][1]}" for k, most in MOST.items() if got[k] and got[k] > most]
    out += [f"{ROWS[k][0]}: refused" for k in ROWS if got.get(k, 0) is None and ROWS[k][1] == "ms"]
    for k, (name, unit) in ROWS.items():
        if got is first or got.get(k) is None or first.get(k) is None:
            continue
        slack = SLACK_MS if unit == "ms" else 1
        worse = first[k] > SLOWER * got[k] if k == "clients" else got[k] > SLOWER * first[k] + slack
        if worse:
            out.append(f"{name}: {got[k]:.1f} {unit}, before {first[k]:.1f} {unit}")
    return out


REPLY = [
    {"type": "message_start", "message": {"id": "msg_stub", "type": "message", "role": "assistant", "model": "stub",
                                          "content": [], "stop_reason": None, "usage": {"input_tokens": 1, "output_tokens": 0}}},
    {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}},
    {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Done. The service restarted."}},
    {"type": "content_block_stop", "index": 0},
    {"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 6}},
    {"type": "message_stop"},
]
SSE = b"".join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n".encode() for e in REPLY)


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Stub(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    disable_nagle_algorithm = True  # as providers do; otherwise Linux holds the reply back for 40 ms
    count = 0
    lock = threading.Lock()

    def do_POST(self):
        n = int(self.headers.get("content-length", 0))
        self.rfile.read(n)
        with Stub.lock:
            Stub.count += 1
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("content-length", str(len(SSE)))
        self.end_headers()
        try:
            self.wfile.write(SSE)
        except OSError:
            pass

    def log_message(self, *a):
        pass


# Names are built from syllables so none belongs to a real person.
SYL = ["ka", "lo", "mi", "ren", "sa", "to", "vel", "dor", "fi", "nu", "ra", "zen", "bo", "li", "mar", "tes"]


def fake_name(rng: random.Random) -> str:
    first = "".join(rng.choice(SYL) for _ in range(2)).capitalize()
    last = "".join(rng.choice(SYL) for _ in range(3)).capitalize()
    return f"{first} {last}"


def short_request(rng: random.Random, i: int) -> str:
    name = fake_name(rng)
    user = name.split()[0].lower()
    head = (f"Please look at deploy.log. {name} ({user}@example.com) saw the error at 14:{i % 60:02d} on port "
            f"54{i % 100:02d} after commit {rng.getrandbits(28):07x}. ")
    filler = ["The service restarted twice and the queue grew to 1,200 jobs. ",
              "The worker pool drained after the retry budget ran out. ",
              "Latency on the read path doubled during the window. ",
              "The migration lock was held for longer than expected. "]
    body = head
    while len(body) < 880:
        body += rng.choice(filler)
    return body[:900]


def source_text() -> str:
    return "".join(f.read_text() for f in sorted((REPO / "rust/holdback/src").glob("*.rs")))


def body_of(text: str) -> bytes:
    return json.dumps({"model": "stub", "max_tokens": 16, "stream": True,
                       "messages": [{"role": "user", "content": text}]}).encode()


class Conn:
    """One persistent HTTP/1.1 connection, timing the first content event and the completed reply."""

    def __init__(self, port: int, path: str):
        self.port, self.path = port, path
        self.c = http.client.HTTPConnection("127.0.0.1", port, timeout=120)

    def send(self, body: bytes) -> tuple[float, float, bytes]:
        t0 = time.perf_counter()
        try:
            self.c.request("POST", self.path, body, {"content-type": "application/json", "x-api-key": "stub-key",
                                                     "anthropic-version": "2023-06-01"})
            r = self.c.getresponse()
        except (http.client.HTTPException, OSError):
            self.c.close()
            self.c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=120)
            raise
        first = None
        chunks = []
        while True:
            line = r.readline()
            if not line:
                break
            chunks.append(line)
            if first is None and b"content_block_delta" in line and line.startswith(b"data:"):
                first = time.perf_counter() - t0
        chunks.append(r.read())
        done = time.perf_counter() - t0
        if r.status != 200:
            raise RuntimeError(f"status {r.status}")
        raw = b"".join(chunks)
        if first is None or events(raw) != REPLY:
            raise RuntimeError("missing or changed event in the stub reply")
        return first, done, raw


def events(raw: bytes) -> list:
    return [json.loads(l[5:]) for l in raw.split(b"\n") if l.startswith(b"data:")]


def footprint(pid: int) -> float | None:
    if sys.platform == "darwin":
        out = subprocess.run(["footprint", "-p", str(pid)], capture_output=True, text=True).stdout
        m = re.search(r"phys_footprint:\s*([\d.]+)\s*([KMG])B", out)
        if not m:
            return None
        return float(m.group(1)) * {"K": 1 / 1024, "M": 1, "G": 1024}[m.group(2)]
    # without the model's file, which macOS does not count either
    m = re.search(r"RssAnon:\s*(\d+)", Path(f"/proc/{pid}/status").read_text())
    return int(m.group(1)) / 1024 if m else None


def cpu_seconds(pid: int) -> float | None:
    try:
        out = subprocess.run(["ps", "-o", "time=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
    except OSError:  # unavailable inside some local sandboxes
        return None
    if not out:
        return None
    parts = [float(p) for p in out.replace("-", ":").split(":")]
    secs = 0.0
    for p in parts:
        secs = secs * 60 + p
    return secs


class Proxy:
    def __init__(self, binary: str, upstream_port: int, work: Path):
        self.binary, self.work = binary, work
        self.env = {k: v for k, v in os.environ.items()
                    if (k in DETECTOR_ENV or not k.startswith("HOLDBACK_"))
                    and k.lower() not in ("http_proxy", "https_proxy", "all_proxy", "no_proxy")
                    and not k.endswith("_API_KEY")}
        for d in ("home", "state", "config"):
            (work / d).mkdir(exist_ok=True)
        cache = Path.home() / ".cache/holdback"
        # Explicit model directories are read-only inputs. A missing file fails locally
        # instead of fetching a model or changing the user's cache during a timed run.
        self.env.setdefault("HOLDBACK_STUDENT_DIR", str(cache / "holdback-student"))
        self.env.setdefault("HOLDBACK_MODEL_DIR", str(cache / "privacy-filter-q4"))
        self.env |= {"HOME": str(work / "home"), "HOLDBACK_STATE_DIR": str(work / "state"),
                     "HOLDBACK_CONFIG_DIR": str(work / "config"),
                     "HOLDBACK_UPSTREAMS": f"stub=http://127.0.0.1:{upstream_port}"}
        self.proc = None
        self.port = None

    def start(self) -> float:
        self.stop()
        self.port = free_port()
        t0 = time.perf_counter()
        with (self.work / "serve.log").open("w") as log:
            self.proc = subprocess.Popen([self.binary, "serve", "--port", str(self.port)], env=self.env,
                                         stdout=subprocess.DEVNULL, stderr=log)
        while self.proc.poll() is None:
            if time.perf_counter() - t0 >= 30:
                self.stop()
                raise TimeoutError("holdback serve did not become ready in 30 seconds")
            c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=1)
            try:
                c.request("GET", "/_holdback/status")
                r = c.getresponse()
                r.read()
                if r.status == 200:
                    return time.perf_counter() - t0
            except (OSError, http.client.HTTPException):
                pass
            finally:
                c.close()
            time.sleep(0.002)
        raise RuntimeError(f"holdback serve exited with {self.proc.returncode}. Check the local detector files.")

    def stop(self):
        if self.proc and self.proc.poll() is None:
            self.proc.kill()
            self.proc.wait()


class Program:
    """One program with its proxy, its connection and the hook of the plugin."""

    def __init__(self, binary: str, upstream_port: int, work: Path):
        self.binary = str(Path(binary).resolve())
        self.name = subprocess.run([self.binary, "--version"], capture_output=True, text=True, check=True).stdout.split()[-1]
        self.px, self.got, self.times = Proxy(self.binary, upstream_port, work), {}, {}
        (work / "bin").mkdir()
        (work / "bin/holdback").symlink_to(self.binary)
        self.conn = None

    def start(self) -> float:
        took = self.px.start()
        self.conn = Conn(self.px.port, "/stub/v1/messages")
        self.env = {**self.px.env, "PATH": f"{self.px.work / 'bin'}:/usr/bin:/bin", "HOLDBACK_HOOKS": "1",
                    "HOLDBACK_PORT": str(self.px.port), "CLAUDE_PLUGIN_ROOT": str(PLUGIN)}
        return took

    def hook(self, tool: str, output: dict) -> float:
        """How long Claude Code waits for the plugin after a tool has returned `output`."""
        event = {"hook_event_name": "PostToolUse", "session_id": "s-1", "tool_name": tool, "tool_input": {}, "tool_response": output}
        t0 = time.perf_counter()
        r = subprocess.run([PLUGIN / "hooks/hook.sh", "PostToolUse", tool], input=json.dumps(event), capture_output=True, text=True, env=self.env)
        took = time.perf_counter() - t0
        if "systemMessage" in json.loads(r.stdout):
            raise RuntimeError("the hook withheld the output")
        return took


    def whole(self, body: bytes) -> float | None:
        """How long Claude Code waits for the plugin's module with a request. None from a program that does not check one."""
        event = b'{"hook_event_name":"Request","session_id":"s-1","body":' + body + b"}"
        t0 = time.perf_counter()
        r = subprocess.run([self.binary, "hook"], input=event, capture_output=True, env=self.env)
        took = time.perf_counter() - t0
        return took if "body" in json.loads(r.stdout) else None


def bash(text: str) -> dict:
    return {"stdout": text, "stderr": "", "interrupted": False, "isImage": False}


def chinese_text() -> str:
    return "".join(f.read_text() for f in sorted((REPO / "docs/zh").glob("*.md")))


def cut(rng: random.Random, text: str, size: int) -> str:
    """`size` characters from a random place."""
    at = rng.randrange(len(text) - size)
    return text[at:at + size]


def turn(i: int, output: str) -> list[dict]:
    """A step of an agent: what it says, the command it runs, and the output."""
    call = {"type": "tool_use", "id": f"toolu_{i:06}", "name": "Bash", "input": {"command": f"sed -n '{i},{i + 40}p' src/part_{i}.rs", "description": f"Read part {i}"}}
    return [{"role": "assistant", "content": [{"type": "text", "text": f"Step {i}: I will look at part {i} of the import."}, call]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": f"toolu_{i:06}", "content": output}]}]


def request(messages: list[dict]) -> bytes:
    return json.dumps({"model": "stub", "max_tokens": 16, "stream": True, "system": "You are a coding agent.", "messages": messages}).encode()


def measure(programs: list[Program], stub_port: int) -> None:
    """Every row of the table for each program. The programs take turns, input by input."""
    rng = random.Random(7)
    direct = Conn(stub_port, "/v1/messages")
    code, chinese = source_text(), chinese_text()

    def note(p: Program, row: str, seconds: float) -> None:
        p.times.setdefault(row, []).append(seconds * 1000)

    def in_turn(i: int) -> list[Program]:
        return programs[i % len(programs):] + programs[:i % len(programs)]

    def through(row: str, bodies: list[bytes]) -> None:
        for i, body in enumerate(bodies):
            straight = direct.send(body)[1]
            for p in in_turn(i):
                note(p, row, p.conn.send(body)[1] - straight)

    def hooks(row: str, tool: str, outputs: list[dict]) -> None:
        for i, output in enumerate(outputs):
            for p in in_turn(i):
                note(p, row, p.hook(tool, output))

    for k in range(3):
        for p in programs:
            note(p, "start", p.start())
            p.conn.send(body_of(short_request(random.Random(1000 + k), 1000 + k)))
    time.sleep(0.5)
    for p in programs:
        p.got["idle"] = footprint(p.px.proc.pid)
    direct.send(body_of("warm up the connection"))

    short = [body_of(short_request(rng, i)) for i in range(40)]
    through("short", short)
    through("resent", short[:1] * 10)
    file = code[60_000:73_000]
    for p in programs:
        p.conn.send(body_of(file))
    lines = file.split("\n")
    through("line", [body_of("\n".join([*lines[:j], lines[j] + f" // edit {j}", *lines[j + 1:]])) for j in range(20, 200, 37)])
    through("long", [body_of(code[at:at + 48_000]) for at in (0, 75_000, 125_000)])
    # each copy differs, so none is a text that holdback knows
    blob = "data:image/png;base64," + "Ab3+Cd4/Ef5+Gh6/" * 6250
    through("uri", [body_of(f"{blob} sent by {fake_name(rng)}, copy {k}") for k in range(5)])

    # Releases before 1.1.6 refuse a request over 2 MB.
    picture = {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgoAAAAN" * 62_500}}
    for k in range(5):
        body = request([{"role": "user", "content": [picture] * 5 + [{"type": "text", "text": f"What differs in {k}?"}]}])
        straight = direct.send(body)[1]
        for p in in_turn(k):
            try:
                note(p, "pictures", p.conn.send(body)[1] - straight)
            except (RuntimeError, OSError, http.client.HTTPException):
                p.got["pictures"] = None
                p.conn = Conn(p.px.port, "/stub/v1/messages")

    # A long conversation has thousands of texts, most of them short.
    said = [{"role": "user", "content": "Please find out why the import is slow, and fix it."}]
    for i in range(1100):
        said += turn(i, cut(rng, code, min(max(int(rng.lognormvariate(4.6, 1)), 20), 8000)))
    through("history", [request(said)])
    for i in range(1100, 1112):
        said += turn(i, cut(rng, code, 1500))
        through("turn", [request(said)])
    through("again", [request(said)] * 5)

    hooks("hook_known", "Bash", [bash("make: nothing to be done")] * 16)
    hooks("hook_short", "Bash", [bash(cut(rng, code, 900)) for _ in range(15)])
    hooks("hook_code", "Bash", [bash(cut(rng, code, 12_000)) for _ in range(9)])
    hooks("hook_chinese", "Bash", [bash(cut(rng, chinese, 4_000)) for _ in range(9)])
    edits = []
    for _ in range(9):
        patch = [f"{'+-'[n % 2]}{line}" for n, line in enumerate(cut(rng, code, 6_000).split("\n")[1:61])]
        edits.append({"filePath": "src/import.rs", "oldString": patch[1][1:], "newString": patch[0][1:], "originalFile": None, "userModified": False,
                      "replaceAll": False, "structuredPatch": [{"oldStart": 1, "oldLines": 30, "newStart": 1, "newLines": 30, "lines": patch}]})
    hooks("hook_edit", "Edit", edits)

    # The conversation from above goes on in hook mode, and each request holds what a tool has just returned.
    for p in programs:
        p.whole(request(said))
    for i in range(1112, 1121):
        output = cut(rng, code, 1500)
        said += turn(i, output)
        for p in in_turn(i):
            p.hook("Bash", bash(output))
            if took := p.whole(request(said)):
                note(p, "hook_request", took)

    batch = [body_of(short_request(random.Random(5000 + i), 5000 + i)) for i in range(128)]
    for p in programs:
        p.got["clients"] = throughput(p, batch, 4)
        beside(p, code)
        p.got["cpu"], p.got["memory"] = cpu_seconds(p.px.proc.pid), footprint(p.px.proc.pid)
        for row, times in p.times.items():
            p.got.setdefault(row, statistics.median(times))


def throughput(p: Program, bodies: list[bytes], clients: int) -> float:
    """New requests per second with `clients` at once."""
    conns = [Conn(p.px.port, "/stub/v1/messages") for _ in range(clients)]
    for conn in conns:
        conn.send(body_of("warm up the connection"))
    start = threading.Barrier(clients + 1, timeout=30)

    def work(i: int) -> None:
        start.wait()
        for body in bodies[i::clients]:
            conns[i].send(body)

    with ThreadPoolExecutor(clients) as pool:
        futures = [pool.submit(work, i) for i in range(clients)]
        before = time.perf_counter()
        start.wait()
        for f in futures:
            f.result()
        return len(bodies) / (time.perf_counter() - before)


def beside(p: Program, code: str, seconds: float = 6) -> None:
    """One session reads long files, and another only goes on talking: how long the second waits."""
    rng, stop, turns = random.Random(4), threading.Event(), []

    def reader() -> None:
        conn = Conn(p.px.port, "/stub/v1/messages")
        while not stop.is_set():
            turns.append(conn.send(request([{"role": "user", "content": "Read the files."}, *turn(len(turns), cut(rng, code, 48_000))]))[1] * 1000)

    body, waits = request([{"role": "user", "content": "Hello, please go on with the plan."}]), []
    p.conn.send(body)
    with ThreadPoolExecutor(1) as pool:
        reading = pool.submit(reader)
        time.sleep(0.5)
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            waits.append(p.conn.send(body)[1] * 1000)
            time.sleep(0.02)
        stop.set()
        reading.result()
    waits.sort()
    p.got |= {"beside": statistics.median(waits), "beside_95": waits[int(len(waits) * 0.95)], "reader": statistics.median(turns)}


def shown(value: float | str | None, unit: str) -> str:
    if value is None:
        return "refused"
    if value == "–":
        return value
    return f"{value:,.0f} {unit}".strip() if value >= 100 else f"{value:.1f} {unit}".strip()


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--bin", action="append", help="a program to measure, this build by default")
    ap.add_argument("--check", action="store_true", help="fail when a limit is passed")
    args = ap.parse_args()
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Stub)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    programs, folders = [], []
    try:
        for binary in args.bin or [DEFAULT_BIN]:
            folders.append(Path(tempfile.mkdtemp(prefix="hb-latency-")))
            programs.append(Program(binary, srv.server_port, folders[-1]))
        measure(programs, srv.server_port)
    finally:
        for p in programs:
            p.px.stop()
        srv.shutdown()
        for folder in folders:
            shutil.rmtree(folder, ignore_errors=True)
    print("| Measure |" + "".join(f" {p.name} |" for p in programs))
    print("| --- |" + " ---: |" * len(programs))
    for k, (name, unit) in ROWS.items():
        print(f"| {name} |" + "".join(f" {shown(p.got.get(k, '–'), unit)} |" for p in programs))
    out = REPO / "bench/results/latency"
    out.mkdir(parents=True, exist_ok=True)
    (out / f"{time.strftime('%Y%m%d-%H%M%S')}.json").write_text(json.dumps([{"program": p.name, **p.got} for p in programs], indent=1))
    bad = over([p.got for p in programs]) if args.check else []
    print(*(f"\nToo much: {line}" for line in bad), sep="")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
