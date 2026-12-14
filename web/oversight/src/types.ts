export interface SessionItem {
  path: string;
  harness: "claude" | "codex" | "opencode" | string;
  label: string;
  /** The session's first prompt, when the transcript has one. */
  title?: string;
  size_kb: number;
  modified_unix: number;
}

export interface SessionsResponse {
  repo: string;
  pinned: string | null;
  sessions: SessionItem[];
}

export interface AlertItem {
  code: string;
  severity: "high" | "medium" | "low";
  turn: number;
  step: number | null;
  summary: string;
  evidence: string;
  files: string[];
}

export interface SemanticUnit {
  id: string;
  title: string;
  category: "boundary" | "core" | "ui" | "tests" | string;
  risk: "high" | "medium" | "low";
  files: string[];
  symbols: string[];
  edit_count: number;
  related_units: string[];
  fingerprint: string;
}

export interface TimelineStep {
  step: number;
  kind: "edit" | "test" | "lint" | "typecheck" | "build" | string;
  label: string;
  detail: string;
  failed: boolean;
  scoped: boolean;
  after_last_test: boolean;
}

export interface TurnItem {
  turn: number;
  prompt: string;
  summary: string;
  tool_calls: number;
  failed_calls: number;
  compactions: number;
  code_files: string[];
  checks_passed: number;
  checks_failed: number;
  check_disclosure?: "failed" | "not_run" | null;
  status: "verified" | "stale" | "unverified" | "untested" | "failed" | "no_code_edits" | string;
  timeline: TimelineStep[];
  alerts: AlertItem[];
}

export interface LockItem {
  id: string;
  files: string[];
  note: string;
  created_unix: number;
}

export interface AuditPayload {
  version?: string;
  harness: string;
  session: string;
  repo: string;
  metrics: {
    total_turns: number;
    code_edit_turns: number;
    total_tool_calls: number;
    failed_calls: number;
    compactions: number;
    code_edit_events: number;
    unique_code_files: number;
    check_events: number;
    noise_compression_pct: number;
    outbound_masked_sightings: number;
  };
  high_churn_files: Record<string, number>;
  semantic_units: SemanticUnit[];
  file_diffs: Record<string, string[]>;
  /** Zero-based indices in file_diffs mapped to one-based uncovered source lines. */
  uncovered_rows?: Record<string, Record<number, number>>;
  coverage?: {
    status: "available" | "unavailable" | string;
    sources: string[];
    stale_sources?: string[];
    covered_changed_lines: number;
    uncovered_changed_lines: number;
    coverage_pct: number | null;
    files: Record<string, { covered: number[]; uncovered: number[] }>;
    /** Changed files the coverage report has no data for: unmeasured, not uncovered. */
    missing_files?: string[];
  };
  configured_runners?: string[];
  /** Whether holdback read the whole session. Turn statuses mean nothing unless this is `complete`. */
  evidence: Evidence;
  alert_counts: Record<string, number>;
  alerts: AlertItem[];
  turns: TurnItem[];
  locks: LockItem[];
}

export interface EvidenceIssue {
  code: string;
  detail: string;
}

export interface Evidence {
  status: "complete" | "incomplete" | "unreadable" | string;
  issues: EvidenceIssue[];
  recovery: string | null;
}

/** The body of a failed `/api` request. A session holdback cannot read carries `evidence`. */
export interface ApiError {
  error?: string;
  evidence?: Evidence;
}
