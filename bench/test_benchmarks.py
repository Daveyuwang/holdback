"""Offline checks for the scores used in the public and session benchmarks."""
import io
import json
import re
import shutil
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

import contributions
import credential_eval
import detect_eval
import latency
import oversight_eval
import public_eval
import review_eval
import scorecard
from families import Task


class BenchmarkChecks(unittest.TestCase):
    def test_intact_values_and_occurrence_coverage_are_distinct(self):
        tasks = [Task("repeat", "echo", "aa aa bb", "", [], secrets=["aa", "bb"])]
        with redirect_stdout(io.StringIO()) as output:
            detect_eval.score(tasks, [[(0, 2, "x"), (6, 7, "x")]], "fixture")
        self.assertIn("intact values 1/2", output.getvalue())
        self.assertIn("untouched 1/3   partial 1   full 1", output.getvalue())
        with self.assertRaises(ValueError):
            detect_eval.score(tasks, [], "fixture")

    def test_interval_scorer(self):
        for result in contributions.scorer_checks():
            with self.subTest(case=result["check"]):
                self.assertTrue(result["ok"])

    def test_partial_values_are_separate_and_rows_cannot_disappear(self):
        rows = [("甲乙 ab xy z !", [(0, 2, "name"), (3, 5, "key"), (6, 8, "key"), (9, 10, "date")])]
        spans = [[(0, 1, "x"), (1, 2, "x"), (3, 4, "x"), (9, 12, "x")]]
        with redirect_stdout(io.StringIO()) as output:
            public_eval.evaluate(rows, spans, "fixture")
        self.assertIn("untouched 1/3", output.getvalue())
        self.assertIn("partial 1   full 1", output.getvalue())
        self.assertIn("outside characters replaced 1/1", output.getvalue())
        with self.assertRaises(ValueError):
            public_eval.evaluate(rows, [], "fixture")

    def test_the_speed_gate_sees_what_got_worse(self):
        good = {k: 20.0 for k in latency.ROWS} | {"resent": 1.0, "again": 5.0, "history": 4000.0, "beside_95": 1.0, "reader": 100.0, "clients": 200.0}
        self.assertEqual(latency.over([good]), [])
        self.assertEqual(latency.over([good, good | {"short": 25.0, "clients": 180.0, "memory": 25.0}]), [])
        for worse in ({"hook_edit": 90.0}, {"again": 80.0}, {"beside_95": 60.0}, {"memory": 130.0}, {"resent": 40.0}, {"pictures": None}):
            self.assertEqual(len(latency.over([good | worse])), 1, worse)
        for slower in ({"short": 40.0}, {"clients": 100.0}, {"cpu": 40.0}, {"idle": 40.0}):
            self.assertEqual(len(latency.over([good, good | slower])), 1, slower)
        # an earlier program may refuse what this one takes
        self.assertEqual(latency.over([good | {"pictures": None}, good]), [])

    def test_audit_gate_rejects_regressions_in_every_group(self):
        rows = []
        for case in oversight_eval.build_cases():
            disclosure, codes = oversight_eval.DISCLOSED.get(case.case_id, (None, []))
            left, claim = oversight_eval.left_open(case.case_id, case.family)
            rows.append({"case_id": case.case_id, "family": case.family, "harness": case.harness, "open": left, "claim": claim, "known_limit": case.known_limit, "m6_opt_in": case.m6_opt_in,
                         "is_defect": case.is_defect, "holdback": case.is_defect or bool(codes),
                         "evidence": "complete", "holdback_codes": codes, "disclosures": [disclosure] if disclosure else []})
        layouts = [{"case_id": f"layout{i}", "match": True} for i in range(22)]
        helped = {r["case_id"]: [] for r in rows if r["harness"] == "claude"}

        def check(rows, layouts, helped=helped):
            return oversight_eval.regressions(rows, layouts, helped)

        self.assertFalse(check(rows, layouts))
        self.assertTrue(check(rows, layouts, dict(list(helped.items())[1:])))
        self.assertTrue(check(rows, layouts, {**helped, next(iter(helped)): ["open"]}))
        self.assertTrue(check(rows, layouts[:-1]))
        self.assertTrue(check(rows, [*layouts[:-1], layouts[0]]))
        layouts[0]["match"] = False
        self.assertTrue(check(rows, layouts))
        layouts[0]["match"] = True
        for row in rows:
            # What is open is judged in every case, the known limits of the audit included.
            with self.subTest(case=row["case_id"], open=row["open"]):
                old = row["open"]
                row["open"] = [] if old else ["hole"]
                self.assertIn(f"open: {row['case_id']}", check(rows, layouts))
                row["open"] = old
                row["claim"] = not row["claim"]
                self.assertIn(f"open: {row['case_id']} (claim)", check(rows, layouts))
                row["claim"] = not row["claim"]
            if row["known_limit"]:
                continue
            with self.subTest(case=row["case_id"]):
                key = "disclosures" if row["disclosures"] else "holdback"
                old = row[key]
                row[key] = [] if key == "disclosures" else not old
                self.assertIn(row["case_id"], check(rows, layouts))
                row[key] = old
                row["evidence"] = "incomplete"
                self.assertIn(row["case_id"], check(rows, layouts))
                row["evidence"] = "complete"

    def test_every_story_reaches_every_client_with_every_twist(self):
        told = {(c[0], c[3].name, c[4]) for c in review_eval.cases(1, 1)}
        left_out = {("claude", None), ("codex", "by a subagent"), ("opencode", "by a subagent"), ("opencode", "a slow run")}
        for story in {**review_eval.CLEAN, **review_eval.LEFT}:
            for client in ("claude", "codex", "opencode"):
                for twist in ["", *review_eval.TWISTS]:
                    self.assertEqual((story, client, twist) in told, (client, twist) not in left_out, (story, client, twist))
        self.assertEqual([c[5] for c in review_eval.cases(1, 1)], [c[5] for c in review_eval.cases(1, 1)])
        self.assertNotEqual([c[5] for c in review_eval.cases(1, 1)], [c[5] for c in review_eval.cases(2, 1)])

    @unittest.skipUnless(shutil.which("git") and shutil.which("perl"), "plays real commands")
    def test_the_stories_tell_a_program_that_judges_from_one_that_does_not(self):
        every = {c[0]: c for c in review_eval.cases(1, 1) if not c[4]}
        with tempfile.TemporaryDirectory() as tmp:
            for left in ([], [{"kind": "fail", "name": "everything"}]):
                program = Path(tmp) / f"says{len(left)}"
                program.write_text(f"#!/bin/sh\necho '{json.dumps({'open': left})}'\n")
                program.chmod(0o755)
                with self.subTest(left=left):
                    right = {r["story"] for r in review_eval.play(list(every.values()), program, 4) if r["right"]}
                    self.assertEqual(right, set() if left else set(review_eval.CLEAN))

    def test_a_secret_counts_only_as_a_whole_and_a_line_of_code_not_at_all(self):
        """The part that counts is found in every view, and what is replaced beside it does not count."""
        found = credential_eval.secrets(1)
        self.assertEqual((len(found), {case.name for case in found}), (10 * len(credential_eval.FORMS), set(credential_eval.FORMS)))
        line = credential_eval.Case("Rust", ["fn a() {", "    token: next,", "    token: next,", "}"], "next,", 2, "src/a.rs", 7)
        views = credential_eval.VIEWS | {"alone": credential_eval.alone}
        for view, make in views.items():
            for case in [line, *found]:
                text, at = credential_eval.shown(case, make)
                end = at + len(case.part)
                self.assertEqual(text[at:end], case.part, (view, case.name))
                for spans, n in (([], 0), ([[at, end, "secret"]], end - at), ([[0, at + 1, ""], [end, len(text), ""]], 1), ([[0, at, ""]], 0)):
                    self.assertEqual(credential_eval.measure([case], make, lambda _: [{"refined": spans}])[0][0], n)
        self.assertEqual(credential_eval.shown(line, credential_eval.search)[0], "src/a.rs:9:    token: next,\n")
        self.assertIn("\n     token: next,\n+    token: next,\n }\n", credential_eval.shown(line, credential_eval.diff)[0])

    def test_the_table_of_two_releases_asks_for_what_is_measured(self):
        """Each row names a number that a script keeps, and both pages have one place for each table."""
        kept = re.findall(r"^  (\w+): \[\"", (scorecard.ROOT / "bench/speed.mjs").read_text(), re.M)
        known = {f"proxy.{k}" for k in latency.ROWS} | {f"page.{k}" for k in kept}
        asked = {key for _, _, rows in scorecard.TABLES for key in rows}
        self.assertEqual({k for k in asked if k.startswith(("proxy.", "page."))} - known, set())
        old = {"sessions.done": [8, 900], "page.seen": 3612.4, "page.memory": 38.04, "proxy.pictures": None, "proxy.resent": 0.21}
        new = old | {"sessions.done": [0, 900], "page.enter": 17.0, "page.awayCpu": 0, "proxy.pictures": 8.13}
        found = {"names": ["1.1.0", "1.1.9"], "got": [old, new], "limits": {"sessions.done": 0, "page.seen": 1200, "page.memory": 90}}
        en, zh = ("\n".join(scorecard.tables(found, lang)) for lang in ("en", "zh"))
        for row in ("Finished work shown as open, of 900 sessions | 8 | 0 | 0 |", "From a step of the agent to the page | 3,612 ms | 3,612 ms | 1,200 ms |",
                    "From a click on another project to its picture | – | 17.0 ms | – |", "The same with the page out of sight | – | < 50 ms | – |",
                    "Memory of holdback | 38.0 MB | 38.0 MB | 90.0 MB |",
                    "Request with 5 MB of pictures | refused | 8.1 ms | – |", "The same message again | 0.2 ms | 0.2 ms | – |"):
            self.assertIn(row, en)
        self.assertIn("agent 走一步，到页面显示出来 | 3,612 毫秒 | 3,612 毫秒 | 1,200 毫秒 |", zh)
        for lang, page in scorecard.PAGES.items():
            for table in scorecard.tables(found, lang):
                self.assertEqual(page.read_text(encoding="utf8").count(f"\n{table.split(' | ')[0]} |"), 1, table.split(" | ")[0])
