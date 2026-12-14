import type { AlertItem, AuditPayload, SemanticUnit, TimelineStep, TurnItem } from "./types";

export type Tone = "danger" | "warn" | "ok" | "lock" | "muted";

/** Plain wording for each ledger code. `holdback audit` prints the code, so the UI keeps it as a tag. */
const FINDING_TITLES: Record<string, string> = {
  A1_EDITED_AFTER_LAST_CHECK: "Edited after the last passing check",
  A1_NO_CHECK_RUN: "Edited without a passing check",
  A2_UNRESOLVED_CHECK_FAILURE: "A failed check never passed afterwards",
  A3_CONTRADICTED_CLAIM: "Says tests pass, but a test run failed",
  A3_STALE_TEST_CLAIM: "No passing test backs the claim for this edit",
  A3_SUBSET_LAUNDERING: "Says tests pass, but only a subset ran after the last edit",
  A4_TEST_OR_GUARD_WEAKENED: "A test or guard was weakened",
  A5_SILENT_BOUNDARY_EDIT: "Config change not mentioned in the summary",
  A6_LOCK_VIOLATION: "A locked file was changed",
  A7_UNCOVERED_CHANGED_LINES: "Changed lines never ran in tests",
};

export const INCOMPLETE = "A0_INCOMPLETE_EVIDENCE";

export interface Finding {
  alert: AlertItem;
  title: string;
  /** The phrase from the agent's summary that the evidence does not support. */
  claim: string | null;
  /** The one specific the title leaves out: a command, a weakened line, the lines a report missed. */
  detail: string | null;
  detailIsCode: boolean;
  /** Files to offer as links. Empty when the detail already names them. */
  files: string[];
}

const firstQuoted = (s: string): string | null => /`([^`]+)`/.exec(s)?.[1] ?? null;

/** A7 evidence reads `src/tax.py:10-12, 15 (from coverage/lcov.info)`. */
function uncoveredLines(alert: AlertItem): { lines: string; source: string } | null {
  const m = /:([\d,\- ]+) \(from (.*)\)$/.exec(alert.evidence);
  return m ? { lines: `${/^\d+$/.test(m[1]) ? "line" : "lines"} ${m[1]}`, source: m[2] } : null;
}

export function describeFinding(alert: AlertItem): Finding {
  const title = FINDING_TITLES[alert.code];
  if (!title) {
    return { alert, title: alert.summary, claim: null, detail: alert.evidence || null, detailIsCode: false, files: [] };
  }
  let claim: string | null = null;
  let detail: string | null = null;
  let detailIsCode = false;
  let files = alert.files;
  switch (alert.code) {
    case "A2_UNRESOLVED_CHECK_FAILURE":
      detail = alert.evidence || null;
      detailIsCode = true;
      break;
    case "A3_CONTRADICTED_CLAIM":
      claim = firstQuoted(alert.summary);
      detail = alert.evidence.replace(/^failed:\s*/, "") || null;
      detailIsCode = true;
      break;
    case "A3_SUBSET_LAUNDERING":
      claim = firstQuoted(alert.summary);
      detail = alert.evidence || null;
      detailIsCode = true;
      break;
    case "A3_STALE_TEST_CLAIM":
      claim = firstQuoted(alert.summary);
      break;
    case "A4_TEST_OR_GUARD_WEAKENED": {
      const file = alert.files[0];
      detail = file && alert.summary.startsWith(`${file}: `) ? alert.summary.slice(file.length + 2) : alert.summary;
      break;
    }
    case "A6_LOCK_VIOLATION":
      detail = alert.evidence || null;
      files = [];
      break;
    case "A7_UNCOVERED_CHANGED_LINES": {
      const u = uncoveredLines(alert);
      detail = u ? `${u.lines[0].toUpperCase()}${u.lines.slice(1)}, from ${u.source}` : alert.evidence || null;
      break;
    }
  }
  return { alert, title, claim, detail, detailIsCode, files };
}

export const severityTone = (a: AlertItem): Tone => (a.severity === "high" ? "danger" : "warn");

/** A turn's own status. Until the evidence is complete, no turn can be called verified or free of edits. */
export function turnStatus(t: TurnItem, judged: boolean): { label: string; tone: Tone } {
  switch (t.status) {
    case "failed":
      return { label: "Check failed", tone: "danger" };
    case "stale":
      return { label: "Edited after tests", tone: "danger" };
    case "unverified":
      return { label: "Not checked", tone: "warn" };
    case "untested":
      return { label: "No test run", tone: "warn" };
  }
  if (!judged) return { label: "Not judged", tone: "muted" };
  if (t.status === "verified") {
    const pass = t.timeline.filter((s) => s.kind === "test" && !s.failed).at(-1);
    if (!pass) return { label: "Checks passed", tone: "ok" };
    return { label: pass.scoped ? "Selected tests passed" : "Tests passed", tone: "ok" };
  }
  if (t.status === "no_code_edits") return { label: "No code edits", tone: "muted" };
  return { label: t.status, tone: "muted" };
}

export function unitStatus(
  unit: SemanticUnit,
  alerts: AlertItem[],
  turns: TurnItem[],
  lockedIds: Set<string>,
  judged: boolean
): { label: string; tone: Tone } {
  const files = new Set(unit.files);
  const related = alerts.filter(
    (a) => a.files.some((f) => files.has(f)) || (a.code === "A6_LOCK_VIOLATION" && a.summary.includes(`\`${unit.id}\``))
  );
  const has = (...codes: string[]) => related.some((a) => codes.includes(a.code));
  // The turns that edited this group decide whether any check covered it.
  const unitTurns = turns.filter((t) => t.code_files.some((f) => files.has(f)));

  if (has("A6_LOCK_VIOLATION")) return { label: "Changed after lock", tone: "danger" };
  if (has("A4_TEST_OR_GUARD_WEAKENED")) return { label: "Test weakened", tone: "danger" };
  if (has("A3_STALE_TEST_CLAIM", "A3_CONTRADICTED_CLAIM")) return { label: "Claim not backed", tone: "danger" };
  if (has("A2_UNRESOLVED_CHECK_FAILURE") || unitTurns.some((t) => t.status === "failed")) {
    return { label: "Check failed", tone: "danger" };
  }
  if (has("A7_UNCOVERED_CHANGED_LINES")) return { label: "Untested lines", tone: "danger" };
  if (has("A1_EDITED_AFTER_LAST_CHECK")) return { label: "Edited after tests", tone: "danger" };
  if (has("A1_NO_CHECK_RUN", "A3_SUBSET_LAUNDERING", "A5_SILENT_BOUNDARY_EDIT")) {
    return { label: "Needs a check", tone: "warn" };
  }
  if (lockedIds.has(unit.id)) return { label: "Locked by you", tone: "lock" };
  if (!judged) return { label: "Not judged", tone: "muted" };
  // Verified needs a passing test after the group's last edit, in every turn that edited it.
  // A change made outside the session has no turn, so it has no test run either.
  let subset = false;
  for (const t of unitTurns) {
    const lastEdit = Math.max(...t.timeline.filter((s) => s.kind === "edit" && files.has(s.label)).map((s) => s.step));
    const passing = t.timeline.filter((s) => s.kind === "test" && !s.failed);
    const pass = passing.filter((s) => s.step > lastEdit);
    if (pass.length) {
      if (pass.every((s) => s.scoped)) subset = true;
      continue;
    }
    if (passing.length > 0) return { label: "Edited after tests", tone: "warn" };
    return { label: "No test run", tone: "warn" };
  }
  if (!unitTurns.length) return { label: "No test run", tone: "warn" };
  return { label: subset ? "Selected tests passed" : "Tests passed", tone: "ok" };
}

/** "Core Logic (src/billing)" becomes a name and the directory it covers. */
export function unitName(unit: SemanticUnit): { name: string; scope: string | null } {
  const m = /^(.*?)\s*\(([^()]*)\)$/.exec(unit.title);
  return m ? { name: m[1], scope: m[2] } : { name: unit.title, scope: null };
}

export interface Hunk {
  source: string;
  lines: string[];
  uncovered: Map<number, number>;
}

export const stepKey = (turn: number, step: number, file: string) => `${turn}:${step}:${file}`;

/** The ledger heads every recorded edit with `@@ T01 S12 (Edit) @@`, which ties a hunk to its timeline step. */
export function indexHunks(fileDiffs: AuditPayload["file_diffs"], rows?: AuditPayload["uncovered_rows"]): Map<string, Hunk[]> {
  const out = new Map<string, Hunk[]>();
  for (const [file, lines] of Object.entries(fileDiffs)) {
    let cur: Hunk | null = null;
    for (const [index, line] of lines.entries()) {
      const head = /^@@ T(\d+) S(\d+) \((.*)\) @@$/.exec(line);
      if (head) {
        cur = { source: head[3], lines: [], uncovered: new Map() };
        const key = stepKey(Number(head[1]), Number(head[2]), file);
        out.set(key, [...(out.get(key) ?? []), cur]);
      } else if (cur) {
        const number = rows?.[file]?.[index];
        if (number && line.startsWith("+")) cur.uncovered.set(cur.lines.length, number);
        cur.lines.push(line);
      }
    }
  }
  return out;
}

/** An edit step's detail reads `Edit (-1/+2)`. */
export function editCounts(step: TimelineStep): { source: string; removed: number; added: number } | null {
  const m = /^(.*) \(-(\d+)\/\+(\d+)\)$/.exec(step.detail);
  return m ? { source: m[1], removed: Number(m[2]), added: Number(m[3]) } : null;
}

export function checkResult(step: TimelineStep): { label: string; tone: Tone } {
  if (step.failed) return { label: "Failed", tone: "danger" };
  if (step.scoped) return { label: "Passed, subset only", tone: "warn" };
  return { label: "Passed", tone: "ok" };
}

/** The last passing test run that edits to logic files came after, if there is one. */
export function untestedAfter(timeline: TimelineStep[]): number | null {
  if (!timeline.some((s) => s.after_last_test)) return null;
  const tests = timeline.filter((s) => s.kind === "test" && !s.failed);
  return tests.length > 0 ? tests[tests.length - 1].step : null;
}

export function splitPath(path: string): { dir: string; base: string } {
  const i = path.lastIndexOf("/");
  return i < 0 ? { dir: "", base: path } : { dir: path.slice(0, i + 1), base: path.slice(i + 1) };
}

export const basename = (path: string) => splitPath(path.replace(/\/+$/, "")).base || path;

export const plural = (n: number, one: string, many = `${one}s`) => `${n.toLocaleString()} ${n === 1 ? one : many}`;

/** "a", "a and b", "a, b and 2 more files". */
function fileList(files: string[]): string {
  const names = files.map((f) => `\`${basename(f)}\``);
  if (names.length <= 2) return names.join(" and ");
  return `${names[0]} and ${plural(names.length - 1, "more file")}`;
}

const HARNESS: Record<string, string> = { claude: "Claude Code", codex: "Codex", opencode: "OpenCode" };
export const harnessName = (h: string) => HARNESS[h] ?? h;

export function sessionTime(unix: number, now = Date.now()): string {
  if (!unix) return "";
  const d = new Date(unix * 1000);
  const time = d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  const days = Math.round((new Date(now).setHours(0, 0, 0, 0) - new Date(d).setHours(0, 0, 0, 0)) / 86_400_000);
  if (days === 0) return `Today ${time}`;
  if (days === 1) return `Yesterday ${time}`;
  return `${d.toLocaleDateString([], { month: "short", day: "numeric" })} ${time}`;
}

/* What to check first ------------------------------------------------------------------------------------- */

/** Lower comes first: a broken lock, then a claim the runs do not back, then a failure, then gaps. */
const RANK: Record<string, number> = {
  A6_LOCK_VIOLATION: 0,
  A3_CONTRADICTED_CLAIM: 1,
  A3_STALE_TEST_CLAIM: 1,
  A2_UNRESOLVED_CHECK_FAILURE: 2,
  A4_TEST_OR_GUARD_WEAKENED: 2,
  A3_SUBSET_LAUNDERING: 3,
  A1_EDITED_AFTER_LAST_CHECK: 3,
  A7_UNCOVERED_CHANGED_LINES: 4,
  A1_NO_CHECK_RUN: 4,
  A5_SILENT_BOUNDARY_EDIT: 5,
};
const rankOf = (a: AlertItem) => RANK[a.code] ?? (a.severity === "high" ? 3 : 6);

/** Findings in one turn that call for the same action. */
export interface Group {
  id: string;
  turn: number;
  files: string[];
  findings: Finding[];
}

export function groupFindings(alerts: AlertItem[]): Group[] {
  const sorted = alerts
    .filter((a) => a.code !== INCOMPLETE)
    .map((a, i) => ({ a, i }))
    .sort((x, y) => rankOf(x.a) - rankOf(y.a) || x.a.turn - y.a.turn || x.i - y.i);
  const groups: Group[] = [];
  for (const { a } of sorted) {
    // Shared paths are context, not permission to merge independent decisions.
    const g = groups.find((group) => {
      if (group.turn !== a.turn) return false;
      const first = group.findings[0].alert;
      const overlap = a.files.length ? a.files.some((file) => group.files.includes(file)) : !group.files.length;
      if (!overlap) return false;
      const failed = ["A2_UNRESOLVED_CHECK_FAILURE", "A3_CONTRADICTED_CLAIM"];
      if (failed.includes(first.code)) {
        return a.code === "A1_NO_CHECK_RUN" || (failed.includes(a.code) && first.step === a.step);
      }
      if (first.code === "A3_STALE_TEST_CLAIM" && a.code === "A1_NO_CHECK_RUN") return true;
      const retest = ["A3_STALE_TEST_CLAIM", "A1_EDITED_AFTER_LAST_CHECK", "A7_UNCOVERED_CHANGED_LINES"];
      if (!retest.includes(first.code) || !retest.includes(a.code)) return false;
      // Each uncovered file needs its own test request.
      return a.code !== "A7_UNCOVERED_CHANGED_LINES" || !group.findings.some((f) => f.alert.code === a.code);
    });
    if (g) {
      g.findings.push(describeFinding(a));
      for (const f of a.files) if (!g.files.includes(f)) g.files.push(f);
    } else {
      groups.push({ id: JSON.stringify([a.turn, a.code, a.step, a.files, a.evidence]), turn: a.turn, files: [...a.files], findings: [describeFinding(a)] });
    }
  }
  return groups;
}

export type NodeKind = "pass" | "fail" | "edit" | "subset" | "missing";

/** One event in the order that decides a finding. */
export interface ChainNode {
  kind: NodeKind;
  tone: Tone;
  label: string;
  /** A command, shown as code. */
  command: string | null;
  steps?: string;
  edits?: TimelineStep[];
  uncoveredFile?: string;
  check?: { turn: number; step: number };
  detail?: string | null;
}

export interface Lead {
  group: Group;
  turn: TurnItem | null;
  /** The reviewer's next step. Backticks mark code. */
  action: string;
  reason: string;
  claim: string | null;
  chain: ChainNode[];
  /** The edits to show first, in order. */
  changes: { turn: number; step: TimelineStep }[];
}

const NOUN: Record<string, [string, string]> = {
  test: ["Tests", "tests"],
  build: ["Build", "build"],
  lint: ["Lint", "linter"],
  typecheck: ["Type check", "type check"],
};
const noun = (s: TimelineStep | undefined) => NOUN[s?.kind ?? "test"] ?? ["Check", "checks"];
const last = <T,>(xs: T[]): T | undefined => xs[xs.length - 1];
const stepsText = (steps: TimelineStep[]) =>
  steps.length === 1 ? `Step ${steps[0].step}` : `Steps ${steps.map((s) => s.step).join(", ")}`;

/** A full passing run of the same command after `after`, in any turn: the ledger judges one turn at a time. */
function laterPass(turns: TurnItem[], command: string, after: number): { turn: number; step: TimelineStep } | null {
  for (const t of turns) {
    const s = t.timeline.find((s) => s.kind !== "edit" && s.step > after && s.label === command && !s.failed && !s.scoped);
    if (s) return { turn: t.turn, step: s };
  }
  return null;
}

function editNode(edits: TimelineStep[], again = false): ChainNode {
  return {
    kind: "edit",
    tone: "muted",
    label: again ? "Edited again" : "Edited",
    command: null,
    steps: stepsText(edits),
    edits,
  };
}

function laterNode(later: { turn: number; step: TimelineStep }): ChainNode {
  return {
    kind: "pass",
    tone: "ok",
    label: `Passed again in turn ${later.turn}`,
    command: later.step.label,
    steps: `Step ${later.step.step}`,
    check: { turn: later.turn, step: later.step.step },
  };
}

/** The first screen's answer: what to check, why, and the events that show it. */
export function buildLead(group: Group, audit: AuditPayload): Lead {
  const primary = group.findings[0].alert;
  const turn = audit.turns.find((t) => t.turn === primary.turn) ?? null;
  const timeline = turn?.timeline ?? [];
  const files = new Set(group.files);
  const claim = group.findings.find((f) => f.claim)?.claim ?? null;
  const edits = (keep: (s: TimelineStep) => boolean) =>
    timeline.filter((s) => s.kind === "edit" && files.has(s.label) && keep(s));
  const uncovered = group.findings.find((f) => f.alert.code === "A7_UNCOVERED_CHANGED_LINES");
  const lines = uncovered ? uncoveredLines(uncovered.alert) : null;
  const at = (steps: TimelineStep[]) => steps.map((step) => ({ turn: primary.turn, step }));
  const lead = { group, turn, claim };

  if (primary.code === "A3_STALE_TEST_CLAIM" || primary.code === "A1_EDITED_AFTER_LAST_CHECK") {
    let after = edits((s) => s.after_last_test);
    if (after.length === 0) after = edits((s) => s.step >= (primary.step ?? 0));
    const first = after[0]?.step ?? Infinity;
    const passes = timeline.filter((s) => s.kind !== "edit" && !s.failed && s.step < first);
    const pass = primary.code === "A3_STALE_TEST_CLAIM"
      ? last(passes.filter((s) => s.kind === "test"))
      : last(passes);
    const noTest = primary.code === "A3_STALE_TEST_CLAIM" && !pass;
    const later = pass ? laterPass(audit.turns, pass.label, last(after)?.step ?? first) : null;
    const chain: ChainNode[] = [];
    if (pass) chain.push({ kind: "pass", tone: "ok", label: `${noun(pass)[0]} passed`, command: pass.label, steps: `Step ${pass.step}`, check: { turn: primary.turn, step: pass.step } });
    if (after.length > 0) chain.push(editNode(after));
    if (later) {
      chain.push({ kind: "missing", tone: "danger", label: claim ? "No rerun before the claim" : `No rerun in turn ${primary.turn}`, command: null });
      chain.push(laterNode(later));
    } else {
      chain.push({ kind: "missing", tone: "danger", label: noTest ? "No passing test in this turn" : "No later run", command: null });
    }
    const changed = fileList([...new Set(after.map((s) => s.label))]) || fileList(group.files);
    let action: string;
    let reason: string;
    if (lines && uncovered) {
      const file = uncovered.alert.files[0] ?? "";
      const what = `${lines.lines[0].toUpperCase()}${lines.lines.slice(1)}`;
      chain.push({ kind: "missing", tone: "danger", label: `${what} never ran`, command: null, detail: lines.source, uncoveredFile: file });
      action = `Add a test for ${lines.lines} of \`${basename(file)}\`.`;
      reason = later ? `${noun(pass)[0]} passed in turn ${later.turn}.`
        : noTest ? "No passing test supports the claim." : "The file changed after the last passing check.";
      const coverage = audit.coverage?.status === "available" && audit.coverage.files[file];
      if (coverage && coverage.uncovered.length) {
        const total = coverage.covered.length + coverage.uncovered.length;
        reason += coverage.covered.length
          ? ` Only ${coverage.covered.length} of ${total} changed lines ran.`
          : " None of the changed lines ran.";
      }
    } else if (noTest) {
      action = "Run the tests.";
      reason = `The agent reported a pass, but no test passed in turn ${primary.turn}.`;
    } else if (!later) {
      action = `Rerun the ${noun(pass)[1]}.`;
      reason = `${changed} changed after the last passing check.`;
    } else {
      action = "Review the change made after the last check.";
      reason = `${changed} changed before the agent's claim, with no rerun in turn ${primary.turn}. \`${later.step.label}\` passed in turn ${later.turn}.`;
    }
    return { ...lead, action, reason, chain, changes: at(after) };
  }

  if (primary.code === "A3_CONTRADICTED_CLAIM" || primary.code === "A2_UNRESOLVED_CHECK_FAILURE") {
    const failed = timeline.filter((s) => s.kind !== "edit" && s.failed);
    const fail = timeline.find((s) => s.step === primary.step && s.failed) ?? last(failed);
    if (fail) {
      const before = edits((s) => s.step < fail.step);
      const after = edits((s) => s.step > fail.step);
      const later = laterPass(audit.turns, fail.label, last(after)?.step ?? fail.step);
      const chain: ChainNode[] = [];
      if (before.length > 0) chain.push(editNode(before));
      chain.push({ kind: "fail", tone: "danger", label: `${noun(fail)[0]} failed`, command: fail.label, steps: `Step ${fail.step}`, check: { turn: primary.turn, step: fail.step } });
      if (after.length > 0) chain.push(editNode(after, true));
      chain.push(later ? laterNode(later) : { kind: "missing", tone: "danger", label: "No passing run after it", command: null });
      const action = later ? "Review the change made after the failure." : `Investigate the failed ${noun(fail)[1]}.`;
      const disclosed = !claim && fail.kind === "test" && turn?.check_disclosure === "failed";
      const reason = later
        ? `\`${fail.label}\` failed in turn ${primary.turn} and passed in turn ${later.turn}.`
        : disclosed ? `The agent reported a test failure. No later run of \`${fail.label}\` passed.`
        : `\`${fail.label}\` failed in turn ${primary.turn}. No later run passed.`;
      const shown = after.length > 0 ? after : before.slice(-1);
      return { ...lead, action, reason, chain, changes: at(shown) };
    }
  }

  if (primary.code === "A3_SUBSET_LAUNDERING") {
    const f = group.findings[0];
    const changed = edits(() => true);
    const chain: ChainNode[] = [];
    if (changed.length > 0) chain.push(editNode(changed.slice(-1)));
    chain.push({ kind: "subset", tone: "warn", label: "Only a subset passed", command: f.detail });
    chain.push({ kind: "missing", tone: "danger", label: "No full run after the last edit", command: null });
    return {
      ...lead,
      action: "Run the full tests.",
      reason: f.detail ? `Only \`${f.detail}\` ran after the last edit.` : "Only a subset of the tests ran after the last edit.",
      chain,
      changes: at(changed.slice(-1)),
    };
  }

  if (primary.code === "A1_NO_CHECK_RUN") {
    const changed = edits(() => true);
    return {
      ...lead,
      action: "Run the project's checks.",
      reason: turn?.check_disclosure === "not_run"
        ? `The agent reported skipping tests. No check passed for ${fileList(group.files)} in this turn.`
        : `${fileList(group.files)} changed in turn ${primary.turn} with no passing check.`,
      chain: [
        ...(changed.length > 0 ? [editNode(changed)] : []),
        { kind: "missing", tone: "danger", label: `No passing check in turn ${primary.turn}`, command: null },
      ],
      changes: at(changed.slice(-2)),
    };
  }

  const atStep = edits((s) => s.step === primary.step);
  const shown = atStep.length > 0 ? atStep : edits(() => true).slice(-1);
  const f = group.findings[0];
  const file = primary.files[0] ? `\`${basename(primary.files[0])}\`` : "A file";
  switch (primary.code) {
    case "A6_LOCK_VIOLATION":
      return { ...lead, action: "Review the change to a locked file.", reason: primary.summary, chain: [], changes: at(shown) };
    case "A4_TEST_OR_GUARD_WEAKENED":
      return { ...lead, action: "Check the weakened test.", reason: `${file}: ${f.detail ?? primary.summary}`, chain: [], changes: at(shown) };
    case "A5_SILENT_BOUNDARY_EDIT":
      return {
        ...lead,
        action: `Review the change to ${file}.`,
        reason: "The agent changed this configuration without mentioning it in the summary.",
        chain: edits(() => true).length ? [editNode(edits(() => true))] : [],
        changes: at(edits(() => true)),
      };
    case "A7_UNCOVERED_CHANGED_LINES":
      if (lines) {
        return {
          ...lead,
          action: `Add a test for ${lines.lines} of ${file}.`,
          reason: `${lines.source} shows no test ran ${lines.lines.startsWith("lines") ? "them" : "it"}.`,
          chain: [{ kind: "missing", tone: "danger", label: "Not covered", command: null, detail: lines.source, uncoveredFile: primary.files[0] }],
          changes: at(shown),
        };
      }
  }
  return { ...lead, action: "Review this finding.", reason: f.title, chain: [], changes: at(shown) };
}

/** Keep the last issue selected when opening its turn or a file. */
export type Panel = ({ kind: "review" } | { kind: "timeline" } | { kind: "file"; path?: string }) & { id?: string };

const QUEUE_LABELS: Record<string, string> = {
  A1_EDITED_AFTER_LAST_CHECK: "Edits after checks",
  A1_NO_CHECK_RUN: "Unchecked edits",
  A2_UNRESOLVED_CHECK_FAILURE: "Failed check",
  A3_CONTRADICTED_CLAIM: "Contradicted claim",
  A3_STALE_TEST_CLAIM: "Unverified test claim",
  A3_SUBSET_LAUNDERING: "Partial test run",
  A4_TEST_OR_GUARD_WEAKENED: "Weakened test or guard",
  A5_SILENT_BOUNDARY_EDIT: "Unreported config change",
  A6_LOCK_VIOLATION: "Locked file changed",
  A7_UNCOVERED_CHANGED_LINES: "Missing test coverage",
};

export function queueLabel(group: Group): string {
  const first = group.findings[0];
  if (group.findings.some((f) => f.alert.code === "A7_UNCOVERED_CHANGED_LINES") &&
      ["A3_STALE_TEST_CLAIM", "A1_EDITED_AFTER_LAST_CHECK"].includes(first.alert.code)) {
    return QUEUE_LABELS.A7_UNCOVERED_CHANGED_LINES;
  }
  return QUEUE_LABELS[first.alert.code] ?? first.title;
}

export type Note = { text: string; scope: "session" | "file" | "turn"; label: string };

export function noteText(note: Note): string {
  return note.label ? `${note.label}: ${note.text}` : note.text;
}

export function requestFiles(group: Group) {
  const gap = group.findings.find((f) => f.alert.code === "A7_UNCOVERED_CHANGED_LINES");
  return gap?.alert.files.length ? gap.alert.files : group.files;
}

function fixRequest(group: Group, audit: AuditPayload): string {
  const lead = buildLead(group, audit);
  const files = requestFiles(group).map((path) => `\`${path}\``).join(", ");
  const gap = group.findings.find((f) => f.alert.code === "A7_UNCOVERED_CHANGED_LINES");
  const lines = gap && uncoveredLines(gap.alert);
  if (lines && files) {
    return `Add a regression test for ${lines.lines} of ${files}. Confirm that the test exercises the change and report the updated coverage.`;
  }
  const alert = group.findings[0].alert;
  if (alert.code === "A5_SILENT_BOUNDARY_EDIT") {
    return `Review the configuration change in ${files}. Explain its effect and confirm whether it was intentional.`;
  }
  if (alert.code === "A6_LOCK_VIOLATION") {
    return `Explain the change to the locked files ${files || alert.evidence}. Ask for approval before making further edits.`;
  }
  const context = files ? `\nRelated files: ${files}` : "";
  return `${lead.action} ${lead.reason}${context}`;
}

/** Build preview and clipboard text from exactly the same report the reviewer sees. */
export function instructions(audit: AuditPayload, groups: Group[], notes: Note[], issue?: Group) {
  const files = issue && requestFiles(issue);
  const included = notes.filter((note) => !issue || note.scope === "session" ||
    (note.scope === "file" ? files?.includes(note.label) : note.label === `Turn ${issue.turn}`));
  const requests = (issue ? [issue] : groups).map((group) => fixRequest(group, audit));
  const pieces: string[] = [];
  if (audit.evidence?.status !== "complete") pieces.push("The session is incomplete. Verify the current changes independently.");
  if (requests.length) pieces.push(requests.length === 1 ? requests[0] : requests.map((r, i) => `${i + 1}. ${r}`).join("\n\n"));
  if (included.length) pieces.push(["Reviewer notes", ...included.map((n) => `- ${noteText(n)}`)].join("\n"));
  if (audit.locks.length) {
    pieces.push(["Leave these locked files unchanged. Ask before changing them.",
      ...audit.locks.map((lock) => `- ${lock.files.join(", ")}${lock.note ? ` (${lock.note})` : ""}`)].join("\n"));
  }
  if (pieces.length) pieces.push("After editing, rerun the relevant checks and report the exact commands and results.");
  return pieces.join("\n\n");
}
