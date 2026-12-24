"""What holdback can be held to, as numbers: two programs beside each other on the same sessions, texts, pages and requests.

  uv run python bench/scorecard.py --bin OLD --bin NEW          measure both, about 15 minutes, and print the tables
  uv run python bench/scorecard.py --bin OLD --bin NEW --write  put them into docs/benchmarks.md and docs/benchmarks.zh-CN.md too
  uv run python bench/scorecard.py --write                      the same with the numbers of the last time

Each number comes from the script that CI runs for it: `review_eval.py`, `credential_eval.py`, `speed.mjs` and `latency.py`, whose
limits are in the last column. `public_eval.py` has the public sets, which CI does not have. Times are medians of --runs runs.
Leave the computer alone meanwhile: a build beside it counts against whichever program is measured then.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import statistics
import subprocess
import sys
from pathlib import Path

import credential_eval
import latency
import public_eval
import review_eval
import spans

ROOT = Path(__file__).resolve().parent.parent
KEPT = spans.RESULTS / "scorecard.json"
PAGES = {"en": ROOT / "docs/benchmarks.md", "zh": ROOT / "docs/benchmarks.zh-CN.md"}
WORDS = {"en": {"most": "Most in CI", "none": "–", "refused": "refused", "ms": "ms", "s": "s"},
         "zh": {"most": "CI 上限", "none": "–", "refused": "被拒绝", "ms": "毫秒", "s": "秒"}}

# The tables: their first heading, and what each row reads in both languages. `{of}` is how many were looked at.
TABLES = [
    ("What is still open", "还有什么没做完", {
        "sessions.done": ("Finished work shown as open, of {of} sessions", "做完了却说没做完，共 {of} 个会话"),
        "sessions.open": ("Open work missed or mistaken, of {of} sessions", "没做完却没说，或者说错了，共 {of} 个会话"),
    }),
    ("Private data", "隐私数据", {
        "texts.left": ("Made-up secrets not replaced as a whole, of {of}", "没有完整替换的虚构密钥，共 {of} 个"),
        "texts.changed": ("Lines of code changed that hold no secret, of {of}", "没有密钥却被改动的代码行，共 {of} 行"),
        "texts.people": ("Personal data left as it was in four public sets, of {of}", "四个公开数据集里漏掉的个人信息，共 {of} 处"),
        "texts.credentials": ("Credentials left as they were in CredData, of {of}", "CredData 里漏掉的凭据，共 {of} 处"),
    }),
    ("The workbench", "工作台", {
        "page.start": ("From the command to a page that answers", "从执行命令到页面能够响应"),
        "page.firstList": ("First list of 25 sessions", "首次列出 25 个会话"),
        "page.picture": ("From opening the page to the picture of the large session", "从打开页面到看见大会话的图"),
        "page.turnEnd": ("At the end of a turn, until the terminal says what is open", "一轮结束，到终端说出还有什么没做完"),
        "page.seen": ("From a step of the agent to the page", "agent 走一步，到页面显示出来"),
        "page.enter": ("From a click on another project to its picture", "点开另一个项目，到看见它的图"),
        "page.asked": ("From the question of an agent in another project to the page", "另一个项目里的 agent 提问，到页面显示出来"),
        "page.idleCpu": ("Processor time per minute, page open and nothing happening", "开着页面、什么也没发生，每分钟占用的处理器时间"),
        "page.awayCpu": ("The same with the page out of sight", "同上，页面不在眼前时"),
        "page.stepCpu": ("Processor time for one step of the agent", "agent 每走一步占用的处理器时间"),
        "page.workPage": ("Processor time of the page per minute of an agent's work", "agent 干活时，页面每分钟占用的处理器时间"),
        "page.memory": ("Memory of holdback", "holdback 占用的内存"),
        "page.weight": ("The page, compressed", "页面大小，压缩后"),
        "page.program": ("The program", "程序大小"),
    }),
    ("The proxy and the hooks", "代理和钩子", {
        "proxy.start": ("From the command to an answer", "从执行命令到能够响应"),
        "proxy.short": ("Message of 900 characters", "900 字符的消息"),
        "proxy.resent": ("The same message again", "同一条消息再发一次"),
        "proxy.line": ("13 KB of code with one line changed", "13 KB 源码改一行"),
        "proxy.long": ("48 KB of new code", "48 KB 新源码"),
        "proxy.uri": ("Data URI of 100 KB beside an email address", "100 KB 的 data URI 附带一个邮箱"),
        "proxy.pictures": ("Request with 5 MB of pictures", "带 5 MB 图片的请求"),
        "proxy.history": ("Conversation of 1,100 turns, first request", "1,100 轮的对话，第一次请求"),
        "proxy.turn": ("Its next turn", "它的下一轮"),
        "proxy.again": ("The same request again", "同一请求再发一次"),
        "proxy.hook_known": ("Hook: output seen before", "钩子：见过的输出"),
        "proxy.hook_short": ("Hook: 900 characters of new output", "钩子：900 字符的新输出"),
        "proxy.hook_code": ("Hook: 12 KB of new code", "钩子：12 KB 新源码"),
        "proxy.hook_chinese": ("Hook: 12 KB of new Chinese text", "钩子：12 KB 新中文"),
        "proxy.hook_edit": ("Hook: edit with 60 changed lines", "钩子：改动 60 行的编辑"),
        "proxy.hook_request": ("Hook: next request of the 1,100 turns", "钩子：1,100 轮对话的下一个请求"),
        "proxy.beside": ("Message while another session reads 48 KB at a time", "另一个会话每次读 48 KB 时，一条消息的耗时"),
        "proxy.cpu": ("Processor time of all this", "以上全部占用的处理器时间"),
        "proxy.idle": ("Memory after the first message", "第一条消息之后的内存"),
        "proxy.memory": ("Memory after all this", "全部跑完之后的内存"),
    }),
]
UNITS = {f"proxy.{k}": unit for k, (_, unit) in latency.ROWS.items()} | {"page.memory": "MB", "page.weight": "KB", "page.program": "MB"}
SHARES = {"texts.left": credential_eval.LEFT, "texts.changed": credential_eval.CHANGED}
# The system counts processor time in steps of 10 ms, and these are measured over a fifth of a minute.
LEAST = {"page.idleCpu": 50, "page.awayCpu": 50}


def sessions(program: Path) -> dict:
    """In how many of the told sessions the list differs from the story, as [wrong, all]."""
    rows = review_eval.play(review_eval.cases(1, 1), program, os.cpu_count() or 4)
    wrong = lambda stories: [sum(r["story"] in stories and not r["right"] for r in rows), sum(r["story"] in stories for r in rows)]
    return {"sessions.done": wrong(review_eval.CLEAN), "sessions.open": wrong(review_eval.LEFT)}


def texts(program: Path) -> dict:
    """What was left and what was changed without need, as [how many, of how many]."""
    spans.BINARY = str(program)
    secrets, lines = credential_eval.secrets(1), credential_eval.code(1, 700)
    replaced = lambda cases: [n for n, _ in credential_eval.measure(cases, credential_eval.in_file, spans.run)]

    def untouched(sets: list[list]) -> list[int]:
        rows = [row for rows in sets for row in rows]
        got = [{i for s, e, _ in r["refined"] for i in range(s, e)} for r in spans.run([text for text, _ in rows])]
        labels = [spans.label_coverage(have, s, e) for have, (_, marks) in zip(got, rows) for s, e, kind in marks if kind not in public_eval.ATTRIBUTES]
        return [labels.count("untouched"), len(labels)]

    return {
        "texts.left": [sum(n < len(case.part) for n, case in zip(replaced(secrets), secrets)), len(secrets)],
        "texts.changed": [sum(n > 0 for n in replaced(lines)), len(lines)],
        "texts.people": untouched([public_eval.benchmark(key) for key in public_eval.SETS]),
        "texts.credentials": untouched([spans.cached("creddata_400", lambda: public_eval.creddata(400))]),
    }


def timed(command: list[str], programs: list[Path], prefix: str) -> list[dict]:
    """One run of `latency.py` or `speed.mjs`: what it kept for each program, and the limits of the latter at the end."""
    out = spans.RESULTS / Path(command[-1]).stem
    subprocess.run([*command, *(a for p in programs for a in ("--bin", str(p)))], cwd=ROOT, check=True)
    kept = json.loads(max(out.glob("*.json"), key=lambda p: p.stat().st_mtime).read_text())
    return [{f"{prefix}.{k}": v for k, v in row.items()} for row in kept]


def measure(programs: list[Path], runs: int) -> dict:
    """All numbers of both programs, and the limits. The order of the programs turns with each run."""
    got = [sessions(p) | texts(p) for p in programs]
    limits, times = {"sessions.done": 0, "sessions.open": 0}, [{} for _ in programs]
    limits |= {k: int(share * got[-1][k][1]) for k, share in SHARES.items()} | {f"proxy.{k}": v for k, v in latency.MOST.items()}
    for run in range(runs):
        turn = list(range(len(programs)))[:: -1 if run % 2 else 1]
        for command, prefix in (([sys.executable, "bench/latency.py"], "proxy"), (["node", "bench/speed.mjs"], "page")):
            rows = timed(command, [programs[i] for i in turn], prefix)
            for i, row in zip(turn, rows):
                for k, v in row.items():
                    times[i].setdefault(k, []).append(v)
            limits |= rows[-1] if prefix == "page" else {}
    for mine, all in zip(got, times):
        mine |= {k: None if None in v else statistics.median(v) for k, v in all.items() if not isinstance(v[0], str)}
    names = [subprocess.run([p, "--version"], capture_output=True, text=True, check=True).stdout.split()[-1] for p in programs]
    return {"names": names, "got": got, "limits": limits}


def shown(got: dict, key: str, lang: str) -> str:
    """A number as the page writes it. A program that refused says so, and one that cannot do it yet has none."""
    words = WORDS[lang]
    if key not in got:
        return words["none"]
    value, unit = got[key], UNITS.get(key, "ms" if key.startswith("page.") else "")
    if value is None:
        return words["refused"]
    if not unit:
        return f"{value[0] if isinstance(value, list) else value:,}"
    if value < LEAST.get(key, 0):
        return f"< {LEAST[key]} {words.get(unit, unit)}"
    return f"{value:,.0f} {words.get(unit, unit)}" if value >= 100 else f"{value:.1f} {words.get(unit, unit)}"


def tables(all: dict, lang: str) -> list[str]:
    out = []
    for en, zh, rows in TABLES:
        head = [en if lang == "en" else zh, *all["names"], WORDS[lang]["most"]]
        body = []
        for key, names in rows.items():
            of = next((g[key][1] for g in all["got"] if isinstance(g.get(key), list)), 0)
            body.append([names[lang == "zh"].format(of=f"{of:,}"), *(shown(g, key, lang) for g in all["got"]), shown(all["limits"], key, lang)])
        out.append("\n".join(f"| {' | '.join(row)} |" for row in [head, ["---", *["---:"] * (len(head) - 1)], *body]))
    return out


def write(all: dict) -> None:
    """Puts each table where the page has the one with the same first heading."""
    for lang, page in PAGES.items():
        text = page.read_text(encoding="utf8")
        for table in tables(all, lang):
            head = re.escape(table.split(" | ")[0])
            text, n = re.subn(rf"^{head} \|.*\n(?:\|.*\n)*", lambda _: table + "\n", text, flags=re.M)
            if n != 1:
                raise SystemExit(f"{page.name} has {n} tables that begin with {table.split(' | ')[0]}")
        page.write_text(text, encoding="utf8")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--bin", type=Path, action="append", help="a program to measure; the last one is the newest")
    parser.add_argument("--runs", type=int, default=3, help="how often the times are measured")
    parser.add_argument("--write", action="store_true", help="put the tables into the benchmarks page of both languages")
    args = parser.parse_args()
    if args.bin:
        KEPT.parent.mkdir(exist_ok=True)
        KEPT.write_text(json.dumps(measure([p.resolve() for p in args.bin], args.runs), indent=1))
    all = json.loads(KEPT.read_text())
    print("\n\n".join(tables(all, "en")))
    if args.write:
        write(all)


if __name__ == "__main__":
    main()
