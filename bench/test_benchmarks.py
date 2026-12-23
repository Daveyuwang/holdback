"""Offline checks for the scores used in the public and session benchmarks."""
import io
import unittest
from contextlib import redirect_stdout

import contributions
import detect_eval
import oversight_eval
import public_eval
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
