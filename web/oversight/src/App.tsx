import { useCallback, useEffect, useMemo, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  ClipboardCheck,
  Copy,
  FileCode2,
  GitBranch,
  Layers,
  Lock,
  RefreshCw,
  Send,
  ShieldCheck,
  Terminal,
  Unlock,
  X,
} from "lucide-react";
import type {
  AlertItem,
  AuditPayload,
  SemanticUnit,
  SessionItem,
  SessionsResponse,
  TurnItem,
} from "./types";

function basename(p: string): string {
  const parts = p.split("/");
  return parts[parts.length - 1] || p;
}

type UnitState = "violated" | "failed" | "stale" | "uncovered" | "unverified" | "untested" | "locked" | "verified";

function computeUnitState(
  unit: SemanticUnit,
  alerts: AlertItem[],
  turns: TurnItem[],
  lockedIds: Set<string>
): { state: UnitState; label: string; badgeClass: string } {
  const unitFiles = new Set(unit.files);
  const relatedAlerts = alerts.filter(
    (a) =>
      a.files.some((f) => unitFiles.has(f)) ||
      (a.code === "A6_LOCK_VIOLATION" && a.summary.includes(`\`${unit.id}\``))
  );
  // The turns that edited this unit decide whether any check covered it.
  const unitTurns = turns.filter((t) => t.code_files.some((f) => unitFiles.has(f)));

  if (relatedAlerts.some((a) => a.code === "A6_LOCK_VIOLATION")) {
    return { state: "violated", label: "Lock Violated", badgeClass: "badge-danger" };
  }
  if (
    relatedAlerts.some(
      (a) =>
        a.code === "A3_STALE_TEST_CLAIM" ||
        a.code === "A3_CONTRADICTED_CLAIM" ||
        a.code === "A4_TEST_OR_GUARD_WEAKENED"
    )
  ) {
    return { state: "stale", label: "Stale Claim", badgeClass: "badge-danger" };
  }
  if (
    relatedAlerts.some((a) => a.code === "A2_UNRESOLVED_CHECK_FAILURE") ||
    unitTurns.some((t) => t.status === "failed")
  ) {
    return { state: "failed", label: "Check Failed", badgeClass: "badge-danger" };
  }
  if (relatedAlerts.some((a) => a.code === "A7_UNCOVERED_CHANGED_LINES")) {
    return { state: "uncovered", label: "Uncovered", badgeClass: "badge-danger" };
  }
  if (
    relatedAlerts.some(
      (a) =>
        a.code === "A1_EDITED_AFTER_LAST_CHECK" ||
        a.code === "A1_NO_CHECK_RUN" ||
        a.code === "A3_SUBSET_LAUNDERING" ||
        a.code === "A5_SILENT_BOUNDARY_EDIT"
    )
  ) {
    return { state: "unverified", label: "Needs Check", badgeClass: "badge-warn" };
  }
  if (lockedIds.has(unit.id)) {
    return { state: "locked", label: "Locked", badgeClass: "badge-lock" };
  }
  // Verified needs a passing test in every turn that edited the unit; a change made outside the session has none.
  if (unitTurns.length === 0 || unitTurns.some((t) => t.status !== "verified")) {
    return { state: "untested", label: "Untested", badgeClass: "badge-warn" };
  }
  return { state: "verified", label: "Verified", badgeClass: "badge-verified" };
}

export default function App() {
  const [sessions, setSessions] = useState<SessionItem[]>([]);
  const [selectedSession, setSelectedSession] = useState<string>("");
  const [audit, setAudit] = useState<AuditPayload | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState<boolean>(true);
  const [autoRefresh, setAutoRefresh] = useState<boolean>(false);

  const [railTab, setRailTab] = useState<"ledger" | "turns">("ledger");
  const [inspectorTab, setInspectorTab] = useState<"timeline" | "diff">("timeline");
  const [selectedUnitId, setSelectedUnitId] = useState<string | null>(null);
  const [selectedTurnNum, setSelectedTurnNum] = useState<number | null>(null);
  const [focusedStep, setFocusedStep] = useState<number | null>(null);
  const [selectedDiffFile, setSelectedDiffFile] = useState<string | null>(null);

  const [steeringUnitId, setSteeringUnitId] = useState<string | null>(null);
  const [steeringDraft, setSteeringDraft] = useState<string>("");
  const [rejections, setRejections] = useState<string[]>([]);
  const [steeringPacket, setSteeringPacket] = useState<string | null>(null);
  const [copied, setCopied] = useState<boolean>(false);
  const [busyAction, setBusyAction] = useState<boolean>(false);

  const fetchAudit = useCallback(async (sessionPath?: string) => {
    try {
      setError(null);
      const q = sessionPath ? `?session=${encodeURIComponent(sessionPath)}` : "";
      const res = await fetch(`/api/audit${q}`);
      const data = await res.json();
      if (!res.ok) {
        setError(data.error || "Failed to load session audit");
        return;
      }
      setAudit(data as AuditPayload);
    } catch (e) {
      setError(e instanceof Error ? e.message : "Network error");
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    let active = true;
    (async () => {
      try {
        const res = await fetch("/api/sessions");
        const data = (await res.json()) as SessionsResponse;
        if (!active) return;
        setSessions(data.sessions || []);
        const initial = data.pinned || data.sessions?.[0]?.path || "";
        setSelectedSession(initial);
        await fetchAudit(initial || undefined);
      } catch (e) {
        if (active) {
          setError(e instanceof Error ? e.message : "Failed to load sessions");
          setLoading(false);
        }
      }
    })();
    return () => {
      active = false;
    };
  }, [fetchAudit]);

  useEffect(() => {
    if (!autoRefresh) return;
    const id = window.setInterval(() => {
      fetchAudit(selectedSession || undefined);
    }, 5000);
    return () => window.clearInterval(id);
  }, [autoRefresh, selectedSession, fetchAudit]);

  const lockedIds = useMemo(
    () => new Set((audit?.locks || []).map((l) => l.id)),
    [audit]
  );

  // Pick a smart initial focus when a new audit loads
  useEffect(() => {
    if (!audit) return;
    if (!selectedUnitId || !audit.semantic_units.some((u) => u.id === selectedUnitId)) {
      const firstAlertFile = audit.alerts[0]?.files[0];
      const match = firstAlertFile
        ? audit.semantic_units.find((u) => u.files.includes(firstAlertFile))
        : audit.semantic_units[0];
      setSelectedUnitId(match?.id ?? null);
    }
    if (selectedTurnNum === null || !audit.turns.some((t) => t.turn === selectedTurnNum)) {
      const alertTurn = audit.alerts.find((a) => a.turn > 0)?.turn;
      const lastTurn = audit.turns[audit.turns.length - 1]?.turn ?? null;
      setSelectedTurnNum(alertTurn ?? lastTurn);
    }
  }, [audit, selectedUnitId, selectedTurnNum]);

  const selectedUnit = useMemo(
    () => audit?.semantic_units.find((u) => u.id === selectedUnitId) ?? null,
    [audit, selectedUnitId]
  );

  const selectedTurn: TurnItem | null = useMemo(() => {
    if (!audit) return null;
    if (selectedTurnNum !== null) {
      return audit.turns.find((t) => t.turn === selectedTurnNum) ?? null;
    }
    return audit.turns[audit.turns.length - 1] ?? null;
  }, [audit, selectedTurnNum]);

  const diffFilesForView = useMemo(() => {
    if (!audit) return [];
    const base = selectedUnit ? selectedUnit.files : Object.keys(audit.file_diffs);
    const available = base.filter((f) => (audit.file_diffs[f]?.length || 0) > 0);
    return available.length > 0 ? available : Object.keys(audit.file_diffs);
  }, [audit, selectedUnit]);

  useEffect(() => {
    if (diffFilesForView.length === 0) {
      setSelectedDiffFile(null);
    } else if (!selectedDiffFile || !diffFilesForView.includes(selectedDiffFile)) {
      setSelectedDiffFile(diffFilesForView[0]);
    }
  }, [diffFilesForView, selectedDiffFile]);

  const handleSessionChange = (path: string) => {
    setSelectedSession(path);
    setSelectedUnitId(null);
    setSelectedTurnNum(null);
    setFocusedStep(null);
    setLoading(true);
    fetchAudit(path);
  };

  const handleToggleLock = async (unit: SemanticUnit) => {
    setBusyAction(true);
    try {
      const isLocked = lockedIds.has(unit.id);
      const endpoint = isLocked ? "/api/unlock" : "/api/lock";
      const body = isLocked
        ? { id: unit.id, session: selectedSession }
        : {
            id: unit.id,
            files: unit.files,
            note: `Verified in holdback watch (${unit.title})`,
            session: selectedSession,
          };
      const res = await fetch(endpoint, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(body),
      });
      const data = await res.json();
      if (res.ok) {
        setAudit(data as AuditPayload);
      } else {
        setError(data.error || "Lock update failed");
      }
    } finally {
      setBusyAction(false);
    }
  };

  const handleAddRejection = (unit: SemanticUnit) => {
    const trimmed = steeringDraft.trim();
    if (!trimmed) return;
    setRejections((prev) => [...prev, `[${unit.id}] ${trimmed}`]);
    setSteeringDraft("");
    setSteeringUnitId(null);
  };

  const handleGenerateSteer = async () => {
    setBusyAction(true);
    try {
      const res = await fetch("/api/steer", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ session: selectedSession, rejections }),
      });
      const data = await res.json();
      if (res.ok && typeof data.packet === "string") {
        setSteeringPacket(data.packet);
        setCopied(false);
      } else {
        setError(data.error || "Failed to generate steering packet");
      }
    } finally {
      setBusyAction(false);
    }
  };

  const handleCopyPacket = async () => {
    if (!steeringPacket) return;
    await navigator.clipboard.writeText(steeringPacket);
    setCopied(true);
    window.setTimeout(() => setCopied(false), 2000);
  };

  const handleSelectAlert = (alert: AlertItem) => {
    if (alert.turn > 0) setSelectedTurnNum(alert.turn);
    setFocusedStep(alert.step);
    setInspectorTab(alert.code === "A7_UNCOVERED_CHANGED_LINES" ? "diff" : "timeline");
    if (audit && alert.files.length > 0) {
      const unit = audit.semantic_units.find((u) =>
        u.files.some((f) => alert.files.includes(f))
      );
      if (unit) setSelectedUnitId(unit.id);
      if (alert.code === "A7_UNCOVERED_CHANGED_LINES") {
        setSelectedDiffFile(alert.files[0]);
      }
    }
  };

  const lockViolationCount = useMemo(
    () => (audit?.alerts || []).filter((a) => a.code === "A6_LOCK_VIOLATION").length,
    [audit]
  );

  const highAlertCount = useMemo(
    () => (audit?.alerts || []).filter((a) => a.severity === "high").length,
    [audit]
  );

  return (
    <div className="app-shell">
      <header className="topbar">
        <div className="brand-group">
          <span className="brand-mark">
            <ShieldCheck size={18} />
            holdback
          </span>
          <span className="brand-sub">Oversight Workbench</span>
          {audit && <span className="repo-pill">{basename(audit.repo)}</span>}
          {audit && <span className="badge badge-neutral">{audit.harness}</span>}
        </div>

        <div className="toolbar-right">
          {sessions.length > 0 && (
            <select
              aria-label="Select agent session"
              className="session-select"
              value={selectedSession}
              onChange={(e) => handleSessionChange(e.target.value)}
            >
              {sessions.map((s) => (
                <option key={s.path} value={s.path}>
                  [{s.harness}] {s.label} ({s.size_kb} KB)
                </option>
              ))}
            </select>
          )}

          {audit && (
            <span
              className="shield-pill"
              title="Outbound privacy layer: masked redaction sightings logged locally (never real values)"
            >
              <ShieldCheck size={14} />
              {audit.metrics.outbound_masked_sightings.toLocaleString()} masked sightings
            </span>
          )}

          <button
            type="button"
            className={`btn ${autoRefresh ? "btn-lock-active" : ""}`}
            onClick={() => setAutoRefresh((v) => !v)}
          >
            {autoRefresh ? "Live (5s)" : "Auto"}
          </button>

          <button
            type="button"
            className="btn"
            onClick={() => fetchAudit(selectedSession || undefined)}
          >
            <RefreshCw size={13} />
            Refresh
          </button>
        </div>
      </header>

      <main className="container">
        {error && (
          <div className="claim-banner stale" role="alert">
            <div className="claim-label">Error</div>
            <div className="claim-text">{error}</div>
          </div>
        )}

        {loading && !audit ? (
          <div className="panel empty-state">Loading session oversight ledger...</div>
        ) : audit ? (
          <>
            {/* KPI Strip */}
            <section className="kpi-grid" aria-label="Session summary metrics">
              <div className="kpi-card">
                <span className="kpi-label">
                  <Layers size={13} /> Process Noise Collapsed
                </span>
                <span className="kpi-value">
                  {audit.metrics.noise_compression_pct.toFixed(1)}%
                </span>
                <span className="kpi-detail">
                  {audit.metrics.total_tool_calls} tool calls -&gt;{" "}
                  {audit.metrics.unique_code_files} files ({audit.semantic_units.length} units)
                </span>
              </div>

              <div className="kpi-card">
                <span className="kpi-label">
                  <AlertTriangle size={13} /> Verification Ledger
                </span>
                <span
                  className={`kpi-value ${
                    highAlertCount > 0
                      ? "danger"
                      : audit.alerts.length > 0
                        ? "warn"
                        : "verified"
                  }`}
                >
                  {audit.alerts.length === 0
                    ? "Clean"
                    : `${audit.alerts.length} gap${audit.alerts.length === 1 ? "" : "s"}`}
                </span>
                <span className="kpi-detail">
                  {highAlertCount} high-severity · {audit.metrics.check_events} checks run
                  {audit.coverage?.status === "available" && audit.coverage.coverage_pct !== null
                    ? ` · ${audit.coverage.coverage_pct.toFixed(0)}% diff cov`
                    : ""}
                </span>
              </div>

              <div className="kpi-card">
                <span className="kpi-label">
                  <Lock size={13} /> Locked Invariants
                </span>
                <span
                  className={`kpi-value ${
                    lockViolationCount > 0
                      ? "danger"
                      : audit.locks.length > 0
                        ? "lock"
                        : ""
                  }`}
                >
                  {lockViolationCount > 0
                    ? `${lockViolationCount} Violated`
                    : `${audit.locks.length} Locked`}
                </span>
                <span className="kpi-detail">
                  SHA-256 verified in .git/holdback-locks.json
                </span>
              </div>

              <div className="kpi-card">
                <span className="kpi-label">
                  <GitBranch size={13} /> Session Horizon
                </span>
                <span
                  className={`kpi-value ${audit.metrics.compactions > 0 ? "warn" : ""}`}
                >
                  {audit.metrics.compactions} compaction
                  {audit.metrics.compactions === 1 ? "" : "s"}
                </span>
                <span className="kpi-detail">
                  {audit.metrics.total_turns} turns ({audit.metrics.code_edit_turns} with code edits)
                </span>
              </div>
            </section>

            {/* Main 2-column workbench */}
            <section className="workbench">
              {/* Left Rail */}
              <aside className="panel" aria-label="Verification ledger and turn navigator">
                <div className="panel-header">
                  <span className="panel-title">Oversight Rail</span>
                  <div className="tabs" role="tablist">
                    <button
                      type="button"
                      role="tab"
                      aria-selected={railTab === "ledger"}
                      className={`tab ${railTab === "ledger" ? "active" : ""}`}
                      onClick={() => setRailTab("ledger")}
                    >
                      Ledger ({audit.alerts.length})
                    </button>
                    <button
                      type="button"
                      role="tab"
                      aria-selected={railTab === "turns"}
                      className={`tab ${railTab === "turns" ? "active" : ""}`}
                      onClick={() => setRailTab("turns")}
                    >
                      Turns ({audit.turns.length})
                    </button>
                  </div>
                </div>

                <div className="rail-list">
                  {railTab === "ledger" ? (
                    audit.alerts.length === 0 ? (
                      <div className="empty-state">
                        <CheckCircle2
                          size={22}
                          color="var(--verified-fg)"
                          style={{ marginBottom: 6 }}
                        />
                        <div>No stale claims, weakened guards, or lock violations detected.</div>
                      </div>
                    ) : (
                      audit.alerts.map((a, idx) => (
                        <button
                          key={`${a.code}-${a.turn}-${a.step}-${idx}`}
                          type="button"
                          className={`rail-item ${
                            selectedTurnNum === a.turn && focusedStep === a.step
                              ? "selected"
                              : ""
                          }`}
                          onClick={() => handleSelectAlert(a)}
                        >
                          <div className="rail-row">
                            <span
                              className={`badge ${
                                a.severity === "high" ? "badge-danger" : "badge-warn"
                              }`}
                            >
                              {a.code}
                            </span>
                            <span className="code-tag">
                              T{String(a.turn).padStart(2, "0")}
                              {a.step ? ` · S${a.step}` : ""}
                            </span>
                          </div>
                          <div className="rail-summary">{a.summary}</div>
                          {a.evidence && <div className="rail-ev">{a.evidence}</div>}
                        </button>
                      ))
                    )
                  ) : audit.turns.length === 0 ? (
                    <div className="empty-state">No code-editing turns in this session.</div>
                  ) : (
                    audit.turns.map((t) => (
                      <button
                        key={t.turn}
                        type="button"
                        className={`rail-item ${selectedTurnNum === t.turn ? "selected" : ""}`}
                        onClick={() => {
                          setSelectedTurnNum(t.turn);
                          setFocusedStep(null);
                          setInspectorTab("timeline");
                        }}
                      >
                        <div className="rail-row">
                          <span className="code-tag">Turn {t.turn}</span>
                          <div className="chip-row">
                            {t.compactions > 0 && (
                              <span className="badge badge-warn">COMPACTED</span>
                            )}
                            <span
                              className={`badge ${
                                t.status === "verified"
                                  ? "badge-verified"
                                  : t.status === "failed" || t.status === "stale"
                                    ? "badge-danger"
                                    : t.status === "unverified" || t.status === "untested"
                                      ? "badge-warn"
                                      : "badge-neutral"
                              }`}
                            >
                              {t.status}
                            </span>
                          </div>
                        </div>
                        <div className="rail-summary">
                          {t.prompt || "(automated turn)"}
                        </div>
                        <div className="rail-ev">
                          {t.tool_calls} tools · {t.code_files.length} files · checks{" "}
                          {t.checks_passed}/{t.checks_passed + t.checks_failed}
                        </div>
                      </button>
                    ))
                  )}
                </div>
              </aside>

              {/* Right Stage: Decision Map + Evidence Inspector */}
              <div className="stage">
                {/* Level 1: Semantic Decision Map */}
                <section className="panel" aria-label="Semantic decision map">
                  <div className="panel-header">
                    <span className="panel-title">
                      <Layers size={15} /> Level 1: Semantic Decision Map (Risk-Ordered)
                    </span>
                    <span className="code-tag">
                      Click a unit to inspect proof · Lock verified units before steering
                    </span>
                  </div>

                  {audit.semantic_units.length === 0 ? (
                    <div className="empty-state">
                      No repository code files were modified in this session.
                    </div>
                  ) : (
                    <div className="units-grid">
                      {audit.semantic_units.map((u) => {
                        const st = computeUnitState(u, audit.alerts, audit.turns, lockedIds);
                        const isLocked = lockedIds.has(u.id);
                        const isSelected = selectedUnitId === u.id;
                        return (
                          <div
                            key={u.id}
                            className={`unit-card ${isSelected ? "selected" : ""}`}
                            onClick={() => {
                              setSelectedUnitId(u.id);
                              // Jump to latest turn touching this unit
                              const matchingTurn = [...audit.turns]
                                .reverse()
                                .find((t) =>
                                  t.code_files.some((f) => u.files.includes(f))
                                );
                              if (matchingTurn) {
                                setSelectedTurnNum(matchingTurn.turn);
                                setFocusedStep(null);
                              }
                            }}
                          >
                            <div className="unit-top">
                              <div>
                                <div className="unit-title">{u.title}</div>
                                <div className="unit-meta">
                                  {u.id} · {u.edit_count} edit{u.edit_count === 1 ? "" : "s"} · #
                                  {u.fingerprint.slice(0, 8)}
                                </div>
                              </div>
                              <span className={`badge ${st.badgeClass}`}>{st.label}</span>
                            </div>

                            {u.symbols.length > 0 && (
                              <div className="chip-row">
                                {u.symbols.slice(0, 6).map((sym) => (
                                  <span key={sym} className="chip" title={`${sym}()`}>
                                    {sym}()
                                  </span>
                                ))}
                              </div>
                            )}

                            <div className="unit-files">
                              {u.files.slice(0, 5).map((f) => {
                                const fc = audit.coverage?.files?.[f];
                                return (
                                  <div key={f} className="unit-file-row">
                                    <span>{f}</span>
                                    <div className="chip-row">
                                      {fc && fc.uncovered.length > 0 && (
                                        <span
                                          className="badge badge-danger"
                                          title={`0 test hits on changed line(s): ${fc.uncovered.join(", ")}`}
                                        >
                                          {fc.uncovered.length} uncovered
                                        </span>
                                      )}
                                      {fc && fc.uncovered.length === 0 && fc.covered.length > 0 && (
                                        <span
                                          className="badge badge-verified"
                                          title={`All ${fc.covered.length} changed line(s) covered`}
                                        >
                                          {fc.covered.length}/{fc.covered.length} hit
                                        </span>
                                      )}
                                      {(audit.high_churn_files[f] || 0) >= 3 && (
                                        <span className="badge badge-warn">
                                          {audit.high_churn_files[f]}x churn
                                        </span>
                                      )}
                                    </div>
                                  </div>
                                );
                              })}
                              {u.files.length > 5 && (
                                <span className="unit-meta">
                                  +{u.files.length - 5} more file(s)
                                </span>
                              )}
                            </div>

                            {u.related_units.length > 0 && (
                              <div className="chip-row">
                                {u.related_units.map((relId) => (
                                  <button
                                    key={relId}
                                    type="button"
                                    className="chip chip-link"
                                    onClick={(e) => {
                                      e.stopPropagation();
                                      setSelectedUnitId(relId);
                                    }}
                                  >
                                    linked -&gt; {relId}
                                  </button>
                                ))}
                              </div>
                            )}

                            <div
                              className="unit-actions"
                              onClick={(e) => e.stopPropagation()}
                            >
                              <button
                                type="button"
                                disabled={busyAction}
                                className={`btn btn-sm ${isLocked ? "btn-lock-active" : ""}`}
                                onClick={() => handleToggleLock(u)}
                              >
                                {isLocked ? <Unlock size={12} /> : <Lock size={12} />}
                                {isLocked ? "Unlock" : "Lock"}
                              </button>

                              <button
                                type="button"
                                className="btn btn-sm"
                                onClick={() =>
                                  setSteeringUnitId(steeringUnitId === u.id ? null : u.id)
                                }
                              >
                                <Send size={12} />
                                Steer
                              </button>

                              <button
                                type="button"
                                className="btn btn-sm"
                                onClick={() => {
                                  setSelectedUnitId(u.id);
                                  setInspectorTab("diff");
                                }}
                              >
                                <FileCode2 size={12} />
                                Diff
                              </button>
                            </div>

                            {steeringUnitId === u.id && (
                              <form
                                className="steer-inline"
                                onClick={(e) => e.stopPropagation()}
                                onSubmit={(e) => {
                                  e.preventDefault();
                                  handleAddRejection(u);
                                }}
                              >
                                <input
                                  type="text"
                                  className="steer-input"
                                  placeholder="Note assumption or fix for next turn..."
                                  value={steeringDraft}
                                  onChange={(e) => setSteeringDraft(e.target.value)}
                                  autoFocus
                                />
                                <button type="submit" className="btn btn-sm btn-primary">
                                  Add
                                </button>
                              </form>
                            )}
                          </div>
                        );
                      })}
                    </div>
                  )}
                </section>

                {/* Level 2 & 3: Evidence & Diff Inspector */}
                <section className="panel" aria-label="Execution proof and diff inspector">
                  <div className="panel-header">
                    <span className="panel-title">
                      {inspectorTab === "timeline" ? (
                        <Terminal size={15} />
                      ) : (
                        <FileCode2 size={15} />
                      )}
                      Level 2/3:{" "}
                      {inspectorTab === "timeline"
                        ? selectedTurn
                          ? `Execution Proof (Turn ${selectedTurn.turn})`
                          : "Execution Proof"
                        : selectedUnit
                          ? `Diff Proof (${selectedUnit.title})`
                          : "Diff Proof"}
                    </span>
                    <div className="tabs" role="tablist">
                      <button
                        type="button"
                        role="tab"
                        aria-selected={inspectorTab === "timeline"}
                        className={`tab ${inspectorTab === "timeline" ? "active" : ""}`}
                        onClick={() => setInspectorTab("timeline")}
                      >
                        Execution Proof
                      </button>
                      <button
                        type="button"
                        role="tab"
                        aria-selected={inspectorTab === "diff"}
                        className={`tab ${inspectorTab === "diff" ? "active" : ""}`}
                        onClick={() => setInspectorTab("diff")}
                      >
                        Diff Proof ({diffFilesForView.length})
                      </button>
                    </div>
                  </div>

                  <div className="inspector-body">
                    {inspectorTab === "timeline" ? (
                      selectedTurn ? (
                        <>
                          {selectedTurn.summary && (
                            <div
                              className={`claim-banner ${
                                selectedTurn.alerts.some((a) => a.code.startsWith("A3_"))
                                  ? "stale"
                                  : ""
                              }`}
                            >
                              <span className="claim-label">
                                {selectedTurn.alerts.some((a) => a.code.startsWith("A3_"))
                                  ? "Agent Summary Claim (Contradicted / Stale)"
                                  : "Agent Summary (Turn " + selectedTurn.turn + ")"}
                              </span>
                              <div className="claim-text">{selectedTurn.summary}</div>
                            </div>
                          )}

                          {selectedTurn.timeline.length === 0 ? (
                            <div className="empty-state">
                              No file edits or verification commands recorded in Turn{" "}
                              {selectedTurn.turn}.
                            </div>
                          ) : (
                            <table className="timeline-table">
                              <thead>
                                <tr>
                                  <th style={{ width: 64 }}>Step</th>
                                  <th style={{ width: 96 }}>Type</th>
                                  <th>File / Command</th>
                                  <th style={{ width: 170 }}>Proof Status</th>
                                </tr>
                              </thead>
                              <tbody>
                                {selectedTurn.timeline.map((s, idx) => (
                                  <tr
                                    key={`${s.step}-${s.kind}-${idx}`}
                                    className={`${s.after_last_test ? "timeline-row-stale" : ""} ${
                                      focusedStep === s.step ? "timeline-row-focus" : ""
                                    }`}
                                  >
                                    <td>S{s.step}</td>
                                    <td>
                                      <span
                                        className={`badge ${
                                          s.kind === "edit"
                                            ? s.after_last_test
                                              ? "badge-danger"
                                              : "badge-neutral"
                                            : s.failed
                                              ? "badge-danger"
                                              : s.scoped
                                                ? "badge-warn"
                                                : "badge-verified"
                                        }`}
                                      >
                                        {s.kind}
                                      </span>
                                    </td>
                                    <td className="timeline-cmd">{s.label}</td>
                                    <td>
                                      {s.after_last_test ? (
                                        <span className="badge badge-danger">
                                          EDITED AFTER TEST
                                        </span>
                                      ) : s.failed ? (
                                        <span className="badge badge-danger">
                                          FAILED {s.detail}
                                        </span>
                                      ) : (
                                        <span>{s.detail || "ok"}</span>
                                      )}
                                    </td>
                                  </tr>
                                ))}
                              </tbody>
                            </table>
                          )}
                        </>
                      ) : (
                        <div className="empty-state">
                          Select a turn or alert on the left rail to inspect execution proof.
                        </div>
                      )
                    ) : diffFilesForView.length === 0 ? (
                      <div className="empty-state">
                        No structured patch hunks captured for this unit (edits may have run via
                        opaque shell scripts).
                      </div>
                    ) : (
                      <div className="diff-layout">
                        <div className="chip-row">
                          {diffFilesForView.map((f) => (
                            <button
                              key={f}
                              type="button"
                              className={`btn btn-sm ${
                                selectedDiffFile === f ? "btn-primary" : ""
                              }`}
                              onClick={() => setSelectedDiffFile(f)}
                            >
                              {f}
                            </button>
                          ))}
                        </div>
                        {selectedDiffFile &&
                          (audit.coverage?.files?.[selectedDiffFile]?.uncovered?.length || 0) > 0 && (
                            <div className="claim-banner stale">
                              <span className="claim-label">
                                Uncovered Changed Lines (0 Test Hits)
                              </span>
                              <div className="claim-text">
                                {selectedDiffFile}: line(s){" "}
                                {audit.coverage!.files[selectedDiffFile].uncovered.join(", ")} (from{" "}
                                {audit.coverage!.sources.join(", ")})
                              </div>
                            </div>
                          )}
                        {selectedDiffFile && (
                          <div className="diff-box">
                            {(audit.file_diffs[selectedDiffFile] || []).map((line, i) => (
                              <div
                                key={i}
                                className={`diff-line ${
                                  line.startsWith("@@")
                                    ? "diff-hunk"
                                    : line.startsWith("+")
                                      ? "diff-add"
                                      : line.startsWith("-")
                                        ? "diff-del"
                                        : ""
                                }`}
                              >
                                {line}
                              </div>
                            ))}
                          </div>
                        )}
                      </div>
                    )}
                  </div>
                </section>
              </div>
            </section>
          </>
        ) : null}
      </main>

      {/* Bottom Sticky Lock-and-Steer Dock */}
      {audit && (
        <footer className="steer-dock" aria-label="Lock and steer bar">
          <div className="dock-info">
            <span className="badge badge-lock">
              <Lock size={11} /> {audit.locks.length} locked
            </span>
            <span className={`badge ${audit.alerts.length > 0 ? "badge-danger" : "badge-verified"}`}>
              {audit.alerts.length} open gap{audit.alerts.length === 1 ? "" : "s"}
            </span>
            {rejections.map((r, i) => (
              <span key={i} className="reject-chip">
                {r}
                <button
                  type="button"
                  aria-label="Remove steering note"
                  onClick={() => setRejections((prev) => prev.filter((_, idx) => idx !== i))}
                >
                  <X size={12} />
                </button>
              </span>
            ))}
          </div>

          <button
            type="button"
            disabled={busyAction}
            className="btn btn-primary"
            onClick={handleGenerateSteer}
          >
            <Send size={13} />
            Build Steering Packet
          </button>
        </footer>
      )}

      {/* Steering Packet Modal */}
      {steeringPacket !== null && (
        <div
          className="modal-backdrop"
          role="dialog"
          aria-modal="true"
          aria-label="Steering packet"
          onClick={() => setSteeringPacket(null)}
        >
          <div className="modal-card" onClick={(e) => e.stopPropagation()}>
            <div className="panel-header">
              <span className="panel-title">
                <Send size={14} /> Structured Steering Packet (Claude Code / Codex / OpenCode / T3 / Orca)
              </span>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => setSteeringPacket(null)}
              >
                <X size={13} /> Close
              </button>
            </div>
            <pre className="modal-pre">{steeringPacket}</pre>
            <div className="panel-header">
              <span className="unit-meta">
                Paste into your active agent thread to enforce locks and fix verification gaps.
              </span>
              <button
                type="button"
                className="btn btn-primary"
                onClick={handleCopyPacket}
              >
                {copied ? <ClipboardCheck size={14} /> : <Copy size={14} />}
                {copied ? "Copied!" : "Copy for Agent"}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
