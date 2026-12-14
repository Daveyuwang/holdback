import { test } from "node:test";
import assert from "node:assert/strict";
import { buildLead, groupFindings, indexHunks, instructions, stepKey, turnStatus, unitStatus } from "../src/model.ts";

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

test("the summary can acknowledge a gap without clearing the check", () => {
  const edit = { kind: "edit", label: file, step: 1, after_last_test: true };
  const failure = { kind: "test", label: "pytest", step: 2, failed: true };
  const missing = alert("A1_NO_CHECK_RUN", [file], 1);
  const failed = alert("A2_UNRESOLVED_CHECK_FAILURE", [file], 2, "pytest");
  const lead = (alerts, timeline, check_disclosure) => {
    const groups = groupFindings(alerts);
    assert.equal(groups.length, 1);
    return buildLead(groups[0], { turns: [{ turn: 1, timeline, check_disclosure }] });
  };
  const skipped = lead([missing], [edit], "not_run");
  assert.match(skipped.reason, /agent reported skipping tests/);
  assert.equal(skipped.chain.at(-1).kind, "missing");
  assert.doesNotMatch(lead([missing], [edit], null).reason, /agent reported/);
  const disclosed = lead([missing, failed], [edit, failure], "failed");
  assert.match(disclosed.reason, /reported a test failure/);
  assert.equal(disclosed.chain[1].command, "pytest");
  assert.equal(disclosed.claim, null);

  const claim = { ...alert("A3_STALE_TEST_CLAIM", [file], 1), summary: "Summary claims `All tests passed` but no test passed" };
  const unsupported = lead([missing, claim], [edit], null);
  assert.equal(unsupported.action, "Run the tests.");
  assert.equal(unsupported.claim, "All tests passed");
  assert.doesNotMatch(unsupported.reason, /after the last passing/);
  assert.match(unsupported.chain.at(-1).label, /No passing test/);
});
