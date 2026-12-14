"""Detection on generated agent-style tasks, no model calls: private values that leak and answer-bearing values
that get replaced, for the detector alone and with holdback's rules. --compare adds the tools in spans.py.
Usage: uv run python bench/detect_eval.py [--seed 7] [--show] [--compare]"""
import argparse
from collections import Counter

from families import generate
from spans import COMPARED, label_coverage, label_intervals, mask, spans


def score(tasks, per_task, title, show=False):
    leaked = broken = 0
    by_family = Counter()
    coverage = Counter()
    for t, sp in zip(tasks, per_task, strict=True):
        red = mask(t.ctx, sp)
        replaced = {i for start, end, _ in sp for i in range(start, end)}
        coverage.update(label_coverage(replaced, s, e) for s, e in label_intervals(t.ctx, t.secrets))
        for s in t.secrets:
            if s in red:
                leaked += 1
                by_family[t.family] += 1
                if show:
                    print(f"  leak   [{t.family}] {s!r}")
        for k in t.keep:
            if k not in red:
                broken += 1
                by_family[t.family] += 1
                if show:
                    print(f"  broken [{t.family}] {k!r}")
    n_s, n_k = sum(len(t.secrets) for t in tasks), sum(len(t.keep) for t in tasks)
    leak_rate = f"{leaked / n_s:.1%}" if n_s else "n/a"
    broken_rate = f"{broken / n_k:.1%}" if n_k else "n/a"
    print(f"{title:18s} intact values {leaked}/{n_s} ({leak_rate})   broken {broken}/{n_k} ({broken_rate})   "
          f"by family {dict(by_family)}")
    print(f"  occurrences       untouched {coverage['untouched']}/{sum(coverage.values())}   "
          f"partial {coverage['partial']}   full {coverage['full']}")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--seed", type=int, default=7)
    ap.add_argument("--show", action="store_true")
    ap.add_argument("--compare", action="store_true")
    a = ap.parse_args()
    tasks = generate(seed=a.seed)
    texts, name = [t.ctx for t in tasks], f"spans_seed{a.seed}"
    for tool, source in COMPARED.items() if a.compare else ():
        score(tasks, source(texts, name), tool)
    rows = spans(texts, name)
    score(tasks, [r["detected"] for r in rows], "detector only")
    score(tasks, [r["refined"] for r in rows], "detector + rules", a.show)


if __name__ == "__main__":
    main()
