"""Exercise installation, init, doctor and undo without controlling the user's service.

    python3 bench/check_install.py /path/to/holdback-platform.tar.gz [--upgrade-from /path/to/old.tar.gz]

Each matching .sha256 file and the pinned distilled model must already be local.
The installer sees a temporary home, an isolated port and no real credentials.
"""
from __future__ import annotations

import argparse
import http.client
import http.server
import json
import os
import subprocess
import tempfile
import threading
import time
from pathlib import Path

from latency import Stub, body_of, free_port

ROOT = Path(__file__).resolve().parents[1]


def require(ok, reason):
    if not ok:
        raise RuntimeError(reason)


def check(archive: Path, home: Path, upstream: int, previous: Path | None = None):
    port = free_port()
    binary = home / ".local/bin/holdback"
    model = Path(os.environ.get("HOLDBACK_STUDENT_DIR", Path.home() / ".cache/holdback/holdback-student"))
    require((model / "model.safetensors").is_file(), "missing local detector")
    config = home / ".codex/config.toml"
    config.parent.mkdir()
    config.write_text('model = "fixture"\n')
    config.chmod(0o600)
    original = config.read_bytes()
    env = {
        "PATH": f"{binary.parent}{os.pathsep}{os.defpath}", "HOME": str(home), "TMPDIR": str(home),
        "HOLDBACK_NO_SERVICE_CTL": "1", "HOLDBACK_PORT": str(port), "HOLDBACK_ARCHIVE": str(previous or archive),
        "HOLDBACK_CONFIG_DIR": str(home / "settings"), "HOLDBACK_STATE_DIR": str(home / "state"),
        "HOLDBACK_STUDENT_DIR": str(model.resolve()), "HOLDBACK_UPSTREAMS": f"stub=http://127.0.0.1:{upstream}",
        "OPENAI_API_KEY": "synthetic-install-only", "HF_ENDPOINT": "http://127.0.0.1:9",
    }

    def run(*args, code=0):
        p = subprocess.run(args, cwd=home, env=env, capture_output=True, timeout=30, check=False)
        require(p.returncode == code, f"{Path(args[0]).name} {args[1]} returned {p.returncode}")
        require(env["OPENAI_API_KEY"].encode() not in p.stdout + p.stderr, "a command printed the fixture key")
        return p.stdout

    def hb(*args, code=0):
        return json.loads(run(binary, *args, "--port", str(port), "--json", code=code))

    install = ("sh", ROOT / "install.sh")
    init = ("init", "--harness", "codex", "--no-service")
    run(*install)
    require(binary.is_file(), "installer missed the temporary home")
    hb(*init, "--dry-run")
    require(config.read_bytes() == original and not list(config.parent.glob("*.before-holdback-*")), "preview wrote files")
    hb(*init)
    once = config.read_bytes()
    require(str(port).encode() in once and env["OPENAI_API_KEY"].encode() not in once, "bad client routing")
    hb(*init)
    require(config.read_bytes() == once, "second init changed the client config")
    require(hb("doctor", code=1)["state"] == "proxy_down", "doctor missed the stopped proxy")
    plan = hb("service", "install", "--dry-run")
    path = Path(plan["path"])
    require(path.resolve().is_relative_to(home) and not path.exists(), "service preview touched the filesystem")
    hb("service", "install")
    unit = path.read_bytes()
    require(str(port).encode() in unit and env["OPENAI_API_KEY"].encode() not in unit, "incorrect service environment")
    hb("service", "install")
    require(path.read_bytes() == unit, "service install is not idempotent")
    if previous:
        old = run(binary, "--version").decode().strip()
        env["HOLDBACK_ARCHIVE"] = str(archive)
        run(*install)
        new = run(binary, "--version").decode().strip()
        require(old != new, "installer did not change the version")
        require(config.read_bytes() == once and path.read_bytes() == unit, "upgrade changed client or service settings")
        hb(*init)
        require(config.read_bytes() == once, "init after upgrade changed client settings")
    with subprocess.Popen([binary, "serve", "--port", str(port)], cwd=home, env=env,
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as server:
        try:
            deadline = time.monotonic() + 15
            while True:
                require(server.poll() is None and time.monotonic() < deadline, "proxy failed to start")
                try:
                    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
                    conn.request("GET", "/_holdback/status")
                    require(conn.getresponse().status == 200, "proxy health check failed")
                    conn.close()
                    break
                except ConnectionRefusedError:
                    time.sleep(0.03)
            conn = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
            conn.request("POST", "/stub/v1/messages", body_of("Send a receipt to fixture@example.test."),
                         {"content-type": "application/json"})
            reply = conn.getresponse()
            require(reply.status == 200 and b"message_stop" in reply.read(), "incomplete proxy response")
            conn.close()
            report = hb("doctor")
            require(report["state"] == "ready" and report["readiness"]["traffic"]["observed"], "doctor missed traffic")
            if previous:
                require(new == "holdback " + report["readiness"]["proxy"]["version"], "wrong proxy version after upgrade")
        finally:
            server.terminate()
    with config.open("a") as f:
        f.write("# keep this comment\n")
    hb(*init, "--undo")
    require(config.read_bytes() == original + b"# keep this comment\n", "undo lost an unrelated edit")
    require(config.stat().st_mode & 0o777 == 0o600, "client file permissions changed")
    hb("service", "uninstall")
    require(not path.exists(), "service file retained")
    run(*install, "--uninstall")
    require(not binary.exists() and (model / "model.safetensors").is_file(), "uninstall changed the wrong files")
    if previous:
        print(f"PASS  {old} to {new}, preserved client and service settings, checked the upgraded proxy")
    print("PASS  Local archive, preview, repeat init, service files, proxy traffic, doctor, undo and uninstall")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--upgrade-from", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="hb-install-") as tmp, http.server.HTTPServer(("127.0.0.1", 0), Stub) as srv:
        thread = threading.Thread(target=srv.serve_forever, daemon=True)
        thread.start()
        try:
            previous = args.upgrade_from.resolve() if args.upgrade_from else None
            check(args.archive.resolve(), Path(tmp).resolve(), srv.server_port, previous)
        finally:
            srv.shutdown()
            thread.join()
