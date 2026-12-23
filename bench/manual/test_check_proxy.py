"""Run with uv run python -m unittest discover -s bench -p test_check_proxy.py."""
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import unittest

import check_proxy as bench


class ProxyAcceptance(unittest.TestCase):
    def test_failed_protocols_exit_nonzero(self):
        with tempfile.TemporaryDirectory() as work, socket.socket() as closed:
            closed.bind(("127.0.0.1", 0))  # Reserve a port without accepting connections.
            env = {**os.environ, "NO_PROXY": "127.0.0.1", "no_proxy": "127.0.0.1",
                   "HOLDBACK_PORT": str(closed.getsockname()[1]), "HOLDBACK_STATE_DIR": work,
                   "ANTHROPIC_API_KEY": "fixture", "BAILIAN_API_KEY": "fixture", "DEEPSEEK_API_KEY": "fixture"}
            p = subprocess.run([sys.executable, bench.__file__, Path(work) / "requests.jsonl"],
                               env=env, capture_output=True, text=True, timeout=60)
            self.assertIn("0/3 passed", p.stdout)
            self.assertEqual(p.returncode, 1)

    def test_only_two_current_redacted_turns_pass(self):
        email = "[PRIVATE_EMAIL_123]"
        prompt = {"role": "user", "content": f"Customer record: email {email}, phone [PRIVATE_PHONE_124]."}
        receipt = {"role": "tool", "content": f"Email sent to {email}."}
        first = {"model": "fixture", "tools": [{"description": bench.TOOL_DESCRIPTION}], "messages": [prompt]}
        second = dict(first, messages=[prompt, receipt])
        unrelated = dict(first, tools=[{"description": "another run"}], messages=[{"content": bench.EMAIL}])
        with tempfile.TemporaryDirectory() as work:
            dump = Path(work) / "requests.jsonl"
            previous = json.dumps(first) + "\n" + json.dumps(second) + "\n"
            for rows, error in [
                ([unrelated, first, second], None),
                ([unrelated], "found 0"),
                ([first], "found 1"),
                ([first, first], "tool loop"),
                ([first, dict(second, messages=[prompt, dict(receipt, content=bench.EMAIL)])], "original fixture value"),
                ([first, dict(second, messages=[dict(prompt, content=prompt["content"] + " "), receipt])], "prompt cache"),
            ]:
                with self.subTest(error=error):
                    dump.write_text(previous + "".join(json.dumps(row) + "\n" for row in rows), encoding="utf-8")
                    if error is None:
                        bench.check_capture(dump, len(previous.encode()), "fixture")
                    else:
                        with self.assertRaisesRegex(ValueError, error):
                            bench.check_capture(dump, len(previous.encode()), "fixture")
