import type { AlertItem, AuditPayload, SemanticUnit, SessionItem, TimelineStep, TurnItem } from "./types";

export type Tone = "danger" | "warn" | "ok" | "lock" | "muted";

/** Plain wording for each ledger code. `holdback audit` prints the code, so the UI keeps it as a tag. */
const FINDING_TITLES: Record<string, string> = {
  A1_EDITED_AFTER_LAST_CHECK: "Edited after the last passing check",
  A1_NO_CHECK_RUN: "Edited without a passing check",
  A2_UNRESOLVED_CHECK_FAILURE: "A failed check never passed afterwards",
  A3_CONTRADICTED_CLAIM: "Says tests pass, but a test run failed",
  A3_STALE_TEST_CLAIM: "Says tests pass, but the code changed after the last test",
  A3_SUBSET_LAUNDERING: "Says tests pass, but only a subset ran after the last edit",
  A4_TEST_OR_GUARD_WEAKENED: "A test or guard was weakened",
  A5_SILENT_BOUNDARY_EDIT: "Config change not mentioned in the summary",
  A6_LOCK_VIOLATION: "A locked file was changed",
  A7_UNCOVERED_CHANGED_LINES: "Changed lines never ran in tests",
};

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
      // Evidence reads `src/tax.py:10-12, 15 (from coverage/lcov.info)`.
      const m = /:([\d,\- ]+) \(from (.*)\)$/.exec(alert.evidence);
      detail = m ? `${/^\d+$/.test(m[1]) ? "Line" : "Lines"} ${m[1]}, from ${m[2]}` : alert.evidence || null;
      break;
    }
  }
  return { alert, title, claim, detail, detailIsCode, files };
}

export const severityTone = (a: AlertItem): Tone => (a.severity === "high" ? "danger" : "warn");

export function turnStatus(t: TurnItem): { label: string; tone: Tone } {
  switch (t.status) {
    case "verified":
      return { label: "Verified", tone: "ok" };
    case "failed":
      return { label: "Check failed", tone: "danger" };
    case "stale":
      return { label: "Edited after tests", tone: "danger" };
    case "unverified":
      return { label: "Not checked", tone: "warn" };
    case "untested":
      return { label: "No test run", tone: "warn" };
    case "no_code_edits":
      return { label: "No code edits", tone: "muted" };
    default:
      return { label: t.status, tone: "muted" };
  }
}

export function unitStatus(
  unit: SemanticUnit,
  alerts: AlertItem[],
  turns: TurnItem[],
  lockedIds: Set<string>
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
  if (lockedIds.has(unit.id)) return { label: "Locked", tone: "lock" };
  // Verified needs a passing test after the group's last edit, in every turn that edited it.
  // A change made outside the session has no turn, so it has no test run either.
  let tested = unitTurns.length > 0;
  for (const t of unitTurns) {
    const lastEdit = Math.max(...t.timeline.filter((s) => s.kind === "edit" && files.has(s.label)).map((s) => s.step));
    const passing = t.timeline.filter((s) => s.kind === "test" && !s.failed);
    if (passing.some((s) => s.step > lastEdit)) continue;
    if (passing.length > 0) return { label: "Edited after tests", tone: "warn" };
    tested = false;
  }
  return tested ? { label: "Verified", tone: "ok" } : { label: "No test run", tone: "warn" };
}

/** "Core Logic (src/billing)" becomes a name and the directory it covers. */
export function unitName(unit: SemanticUnit): { name: string; scope: string | null } {
  const m = /^(.*?)\s*\(([^()]*)\)$/.exec(unit.title);
  return m ? { name: m[1], scope: m[2] } : { name: unit.title, scope: null };
}

export interface Hunk {
  source: string;
  lines: string[];
}

export const stepKey = (turn: number, step: number, file: string) => `${turn}:${step}:${file}`;

/** The ledger heads every recorded edit with `@@ T01 S12 (Edit) @@`, which ties a hunk to its timeline step. */
export function indexHunks(fileDiffs: AuditPayload["file_diffs"]): Map<string, Hunk[]> {
  const out = new Map<string, Hunk[]>();
  for (const [file, lines] of Object.entries(fileDiffs)) {
    let cur: Hunk | null = null;
    for (const line of lines) {
      const head = /^@@ T(\d+) S(\d+) \((.*)\) @@$/.exec(line);
      if (head) {
        cur = { source: head[3], lines: [] };
        const key = stepKey(Number(head[1]), Number(head[2]), file);
        out.set(key, [...(out.get(key) ?? []), cur]);
      } else if (cur) {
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

export function sessionLabel(s: SessionItem): string {
  const what = s.title || s.label;
  // Em spaces: a select collapses runs of ordinary spaces.
  return [sessionTime(s.modified_unix), harnessName(s.harness), what].filter(Boolean).join("\u2003");
}
