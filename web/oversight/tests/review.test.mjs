import { test } from "node:test";
import assert from "node:assert/strict";
import { groupFindings, indexHunks, instructions, stepKey, turnStatus, unitStatus } from "../src/model.ts";

const file = "src/discount.rs";
const config = "ci.yml";
const alert = (code, files, step, evidence = "", turn = 1) =>
  ({ code, files, step, evidence, turn, severity: "high", summary: "" });
const gap = (path) => alert("A7_UNCOVERED_CHANGED_LINES", [path], 11, path + ":10 (from lcov.info)");
const groups = groupFindings([
  gap(file),
  alert("A5_SILENT_BOUNDARY_EDIT", [config], 12),
  alert("A1_EDITED_AFTER_LAST_CHECK", [file, config], 11),
  alert("A3_STALE_TEST_CLAIM", [file, config], 12),
  alert("A2_UNRESOLVED_CHECK_FAILURE", ["view.ts"], 14, "npm test", 2),
  alert("A1_NO_CHECK_RUN", ["view.ts"], 13, "", 2),
]);

test("a config edit, a missing test and a failed check need separate actions", () => {
  assert.deepEqual(groups.map((g) => g.findings.length), [3, 2, 1]);
  assert.deepEqual(groups[2].files, [config]);
  const anotherGap = groupFindings([alert("A3_STALE_TEST_CLAIM", [file, "tax.rs"], 11), gap(file), gap("tax.rs")]);
  assert.equal(anotherGap.length, 2);
});

test("copying one issue keeps shared constraints and omits unrelated notes", () => {
  const audit = {
    evidence: { status: "complete" },
    locks: [{ files: ["locked.rs"], note: "Preserve this API" }],
    turns: [{ turn: 2, timeline: [{ step: 14, kind: "test", failed: true, label: "npm test" }] }],
  };
  const notes = [
    { scope: "file", label: file, text: "Check rounding" },
    { scope: "file", label: config, text: "Check CI" },
    { scope: "session", label: "", text: "Keep formatting" },
    { scope: "turn", label: "Turn 2", text: "Check view" },
  ];
  const one = instructions(audit, groups, notes, groups[0]);
  for (const text of ["line 10", file, "Check rounding", "Keep formatting", "locked.rs", "Preserve this API"]) {
    assert.ok(one.includes(text), text);
  }
  assert.doesNotMatch(one, /ci.yml|Check CI|npm test|Check view|A7_/);
  const all = instructions(audit, groups, notes);
  for (const text of ["line 10", "npm test", config, "Check CI", "Check view"]) assert.ok(all.includes(text), text);
  assert.doesNotMatch(all, /A[1-7]_/);
  assert.match(instructions({ ...audit, evidence: { status: "incomplete" } }, [], []), /incomplete/);
});

test("reported passes describe the run, and locks describe the reviewer's decision", () => {
  const turn = { status: "verified", code_files: [file], timeline: [
    { kind: "edit", label: file, step: 1 },
    { kind: "test", step: 2, scoped: true, failed: false },
  ] };
  const unit = { id: "billing", files: [file] };
  assert.equal(turnStatus(turn, true).label, "Selected tests passed");
  assert.equal(unitStatus(unit, [], [turn], new Set(), true).label, "Selected tests passed");
  assert.equal(unitStatus(unit, [], [turn], new Set(["billing"]), true).label, "Locked by you");
  assert.equal(turnStatus(turn, false).label, "Not judged");
  turn.timeline[1].scoped = false;
  assert.equal(turnStatus(turn, true).label, "Tests passed");
});

test("link only the mapped addition, even with multiple hunks in one step", () => {
  const diffs = { [file]: ["@@ T01 S11 (Edit) @@", "-old", "+new", "@@ T01 S11 (Edit) @@", "+other"] };
  const hunks = indexHunks(diffs, { [file]: { 1: 9, 4: 10 } }).get(stepKey(1, 11, file));
  assert.equal(hunks[0].uncovered.size, 0);
  assert.deepEqual([...hunks[1].uncovered], [[0, 10]]);
});
