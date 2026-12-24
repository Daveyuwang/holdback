"""Credentials in code: whether a secret goes wherever people and programs write one, and whether the code that handles one stays.

  secrets   made-up secrets of nine kinds, in the 98 ways to write one in rust/holdback/src/testdata/secret_forms.json: a dotenv
            file, a Kubernetes manifest, a connection string, an option of a command, a header, a table, a sentence. A secret
            counts only when all of it is replaced
  code      lines of public code that give a field such as `token` or `password` something without quotes: a variable, a call, a
            type. Every replacement there is a mistake. The lines come from the crates of Cargo.lock in cargo's registry, which
            `cargo build` has fetched, and from the Python and npm packages of this repository when they are installed

Both are shown as an agent sees them: in the file, with the number of each line, in a diff and in the output of a search. A line of
code is also shown alone, where nothing around it says that it is code.

Usage: uv run python bench/credential_eval.py [--seed 1] [--lines 700] [--held-out] [--bin OLD --bin NEW] [--show 20] [--check]
--seed draws other secrets and other lines, --lines says how many of each language. --held-out takes every line that was in none
of the samples with which the rules were written. --check fails when a secret in a hundred is
left or a line in fifty is changed. --show prints what went wrong with the last program.
"""
import argparse
import base64
import json
import random
import re
import string
import sys
from collections import Counter
from dataclasses import dataclass
from pathlib import Path

import spans

ROOT = Path(__file__).resolve().parent.parent
FORMS = json.loads((ROOT / "rust/holdback/src/testdata/secret_forms.json").read_text(encoding="utf8"))
CODE = {
    "Rust": (Path.home() / ".cargo/registry/src", "*/*/src/**/*.rs"),
    "Python": (ROOT / ".venv/lib", "python3*/site-packages/**/*.py"),
    "JavaScript": (ROOT / "web/oversight/node_modules", "**/*.[jt]s"),
}
FIELD = r"(?:[A-Za-z_][\w.-]*)?(?:(?i:password|passwd|passphrase|secret|(?:api|private|access|secret)_?key)|(?<![A-Za-z])token|Token|(?<![A-Za-z])(?:auth|pwd)|_key)"
LINE = re.compile(rf"^[ \t]*(?:(?:export|pub|public|private|readonly|const|let|var|val) )*{FIELD}\??[ \t]*(?::=|[:=])[ \t]*([^\s\"'`=:>\[({{|0-9][^\n\"'`]*)$", re.M)
WRITTEN_WITH = (1, 31, 77)  # the seeds of the samples that were looked at while the rules were written
LEFT, CHANGED = 0.01, 0.02  # the shares of secrets and of lines that --check lets pass


@dataclass
class Case:
    name: str  # the form or the language
    lines: list
    part: str  # the secret, or what stands after the field in a line of code
    at: int = -1  # the line of code that counts; in a form all lines do
    path: str = "config/app"
    first: int = 1  # the number of the first line


def secrets(seed: int) -> list:
    """Ten secrets in each form, of the kinds that can stand there. A word is a password and never a token."""
    rng, low, alnum = random.Random(seed), string.ascii_lowercase, string.ascii_letters + string.digits
    some = lambda n, of=alnum: "".join(rng.choice(of) for _ in range(n))
    words = "river stone maple harbor winter copper lantern meadow falcon amber violet canyon pepper marble saddle thunder".split()
    kinds = {
        "token": lambda: some(32),
        "hexadecimal": lambda: some(40, "0123456789abcdef"),
        "short": lambda: some(10),
        "letters": lambda: some(16, low),
        "uuid": lambda: "-".join(some(n, "0123456789abcdef") for n in (8, 4, 4, 4, 12)),
        "words": lambda: "-".join(rng.sample(words, 3)) + str(rng.randint(10, 99)),
        "human": lambda: rng.choice(words).capitalize() + str(rng.randint(1000, 9999)) + rng.choice("!@#$%*"),
        "symbols": lambda: some(4) + "".join(rng.choice("!#%*+-.:;,?@^_~=") + some(2) for _ in range(4)),
        "phrase": lambda: " ".join(rng.sample(words, 4)),
    }
    out = []
    for name, form in FORMS.items():
        mark = re.search(r"\{[vqpbs]\}", form).group()
        password = any(word in form.lower() for word in ("passw", "pwd", "sshpass", "curl -u", "密码", "identified", "://"))
        fits = [kind for kind in kinds if kind != "phrase" and (password or kind not in ("words", "human")) and not (kind == "symbols" and mark in ("{q}", "{p}")) and not (kind == "human" and mark == "{p}")]
        if mark == "{s}":
            fits = ["phrase"]
        for i in range(10):
            secret = kinds[fits[i % len(fits)]]()
            if mark == "{b}":
                secret = base64.b64encode(f"app:{secret}".encode()).decode()
            out.append(Case(name, form.replace(mark, secret).split("\n"), secret))
    return out


def code(seed: int, most: int, of_a_file: int = 2) -> list:
    """Lines of public code with a credential's field, `most` of each language, and the 15 lines around each."""
    out = []
    for language, (root, pattern) in CODE.items():
        files = sorted(path for path in root.glob(pattern) if path.is_file() and path.stat().st_size < 400_000)
        random.Random(seed).shuffle(files)
        found = 0
        for path in files:
            text = path.read_text(encoding="utf8", errors="replace")
            matches = [m for m in LINE.finditer(text) if len(m.group()) < 160]
            random.Random(found).shuffle(matches)
            for m in matches[:of_a_file]:
                lines, i = text.split("\n"), text.count("\n", 0, m.start(1))
                begin = max(0, i - 15)
                out.append(Case(language, lines[begin:i + 16], m.group(1).rstrip(), i - begin, "/".join(path.parts[-3:]), begin + 1))
                found += 1
            if found >= most:
                break
    return out


def held_out(seed: int) -> list:
    """One of each line that the rules were not written with."""
    words = lambda case: case.lines[case.at].strip()
    known = {words(case) for looked_at in WRITTEN_WITH for case in code(looked_at, 700)}
    return list({words(case): case for case in code(seed, sys.maxsize, sys.maxsize) if words(case) not in known}.values())


def rows(case: Case, lead, around: int = 15) -> list:
    """The lines of a case up to `around` lines from the one that counts, each with what stands in front of it."""
    return [(lead(i), line, case.at in (-1, i)) for i, line in enumerate(case.lines) if case.at < 0 or abs(i - case.at) <= around]


def in_file(case: Case) -> list:
    return rows(case, lambda i: "")


def numbered(case: Case) -> list:
    return rows(case, lambda i: f"{case.first + i:6}\t")


def diff(case: Case) -> list:
    head = [f"diff --git a/{case.path} b/{case.path}", f"--- a/{case.path}", f"+++ b/{case.path}", f"@@ -{case.first},6 +{case.first},7 @@"]
    return [("", line, False) for line in head] + rows(case, lambda i: "+" if case.at in (-1, i) else " ", 3)


def search(case: Case) -> list:
    return rows(case, lambda i: f"{case.path}:{case.first + i}:", 0)


def alone(case: Case) -> list:
    return rows(case, lambda i: "", 0)


VIEWS = {"in the file": in_file, "with line numbers": numbered, "in a diff": diff, "in a search": search}


def shown(case: Case, view) -> tuple:
    """The text of a view, and where the part that counts is in it."""
    text, place = "", None
    for lead, line, counts in view(case):
        if counts and place is None and case.part in line:
            place = len(text) + len(lead) + line.rindex(case.part)
        text += lead + line + "\n"
    return text, place


def measure(cases: list, view, run) -> list:
    """For each case the number of characters replaced in the part that counts, and the text with what was replaced masked."""
    texts = [shown(case, view) for case in cases]
    out = []
    for case, (text, at), row in zip(cases, texts, run([text for text, _ in texts])):
        end = at + len(case.part)
        got = {i for start, stop, _ in row["refined"] for i in range(max(start, at), min(stop, end))}
        begin, stop = text.rfind("\n", 0, at) + 1, text.find("\n", at)
        out.append((len(got), "".join("▮" if i in got else c for i, c in enumerate(text[begin:stop], begin))))
    return out


def report(binary: Path, found: list, lines: list, show: int) -> bool:
    """Prints what a program left and what it changed, and says whether both shares are small enough."""
    spans.BINARY = str(binary)
    print(f"\n{binary}")
    passed, wrong = True, []
    for view, make in VIEWS.items():
        left = [(case, text) for case, (n, text) in zip(found, measure(found, make, spans.run)) if n < len(case.part)]
        passed &= len(left) <= LEFT * len(found)
        wrong += [f"left {view}, {case.name}: {text.strip()}" for case, text in left]
        print(f"  secrets {view:18} {len(left):4} of {len(found)} not replaced as a whole ({100 * len(left) / len(found):.1f} %)")
    for view, make in (VIEWS | {"alone": alone}).items():
        if not lines:
            break
        changed = [(case, text) for case, (n, text) in zip(lines, measure(lines, make, spans.run)) if n]
        passed &= len(changed) <= CHANGED * len(lines)
        wrong += [f"changed {view}, {case.name}: {text.strip()}" for case, text in changed]
        by = Counter(case.name for case, _ in changed)
        print(f"  code    {view:18} {len(changed):4} of {len(lines)} lines changed ({100 * len(changed) / len(lines):.1f} %)  {dict(by) or ''}")
    for line in random.Random(1).sample(wrong, min(show, len(wrong))):
        print("   ", line[:200])
    return passed


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--lines", type=int, default=700, help="lines of code of each language")
    parser.add_argument("--held-out", action="store_true", help="only lines that the rules were not written with")
    parser.add_argument("--bin", type=Path, action="append", help="a program to measure, this build by default")
    parser.add_argument("--show", type=int, default=0, help="print this many mistakes of the last program")
    parser.add_argument("--check", action="store_true", help="fail when the last program makes too many")
    args = parser.parse_args()
    found, lines = secrets(args.seed), held_out(args.seed) if args.held_out else code(args.seed, args.lines)
    print(f"{len(found)} secrets in {len(FORMS)} forms; lines of code: {dict(Counter(case.name for case in lines))}")
    binaries = args.bin or [Path(spans.BINARY)]
    passed = [report(binary, found, lines, args.show if binary == binaries[-1] else 0) for binary in binaries]
    return int(args.check and not (passed[-1] and lines))


if __name__ == "__main__":
    sys.exit(main())
