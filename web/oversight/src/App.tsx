import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { CircleAlert, CircleCheck, CircleDashed, RefreshCw, TriangleAlert, X } from "lucide-react";
import type { AuditPayload, SemanticUnit, SessionItem, SessionsResponse } from "./types";
import type { Finding } from "./model";
import { basename, describeFinding, indexHunks, plural, sessionLabel } from "./model";
import { FindingList, type FileFocus } from "./parts";
import { Turn } from "./Turn";
import { Rail, type CopyState } from "./Rail";

const LIVE_INTERVAL_MS = 5000;
const NO_KEY = "This page lacks the key of this holdback watch.";

/** The key in the link that `holdback watch` printed. The page keeps it for this tab, so a reload still works,
 * and takes it out of the address bar. */
const key = (() => {
  const fromLink = new URLSearchParams(window.location.hash.slice(1)).get("token");
  if (fromLink) {
    sessionStorage.setItem("holdback-watch-key", fromLink);
    history.replaceState(null, "", window.location.pathname + window.location.search);
  }
  return sessionStorage.getItem("holdback-watch-key") ?? "";
})();

/** A request to the API of `holdback watch`, which answers only with the key. */
function api(url: string, body?: unknown) {
  const headers: Record<string, string> = { "x-holdback-secret": key };
  if (body === undefined) return fetch(url, { headers });
  headers["content-type"] = "application/json";
  return fetch(url, { method: "POST", headers, body: JSON.stringify(body) });
}

async function postJson(url: string, body: unknown) {
  const res = await api(url, body);
  const data = await res.json();
  if (!res.ok) throw new Error(data.error || `${url} answered ${res.status}`);
  return data;
}

function Verdict({ audit, flaggedTurns, sessionFindings }: { audit: AuditPayload; flaggedTurns: number; sessionFindings: number }) {
  const m = audit.metrics;
  const high = audit.alerts.filter((a) => a.severity === "high").length;
  const noCode = m.code_edit_events === 0 && audit.alerts.length === 0;

  let title: string;
  if (noCode) title = "This session changed no code";
  else if (flaggedTurns > 0) title = `${plural(flaggedTurns, "turn")} ${flaggedTurns === 1 ? "needs" : "need"} another look`;
  else if (sessionFindings > 0) title = `${plural(sessionFindings, "finding")} to look at`;
  else title = "Nothing to flag in this session";

  const Icon = noCode ? CircleDashed : high > 0 ? CircleAlert : audit.alerts.length > 0 ? TriangleAlert : CircleCheck;
  const tone = noCode ? "muted" : high > 0 ? "danger" : audit.alerts.length > 0 ? "warn" : "ok";

  const cov = audit.coverage;
  const covTotal = cov ? cov.covered_changed_lines + cov.uncovered_changed_lines : 0;

  return (
    <header className="verdict">
      <Icon size={24} className={`verdict-icon tone-${tone}`} aria-hidden />
      <div>
        <h1>{title}</h1>
        <p>
          {audit.alerts.length > 0 && (
            <>
              <strong>{plural(audit.alerts.length, "finding")}</strong>
              {high > 0 && `, ${high === audit.alerts.length ? (high === 1 ? "high severity" : "all high severity") : `${high} of them high severity`}`}
              .{" "}
            </>
          )}
          {m.code_edit_events > 0 ? (
            <>
              The agent changed <strong>{plural(m.unique_code_files, "file")}</strong> over{" "}
              {plural(m.code_edit_turns, "turn")}, with {plural(m.total_tool_calls, "tool call")} and{" "}
              {m.check_events === 0 ? "no check runs" : plural(m.check_events, "check run")}.
            </>
          ) : (
            <>
              {plural(m.total_turns, "turn")} and {plural(m.total_tool_calls, "tool call")}, none of them a code edit.
            </>
          )}
          {cov?.status === "available" && covTotal > 0 && (
            <>
              {" "}
              <strong>
                {cov.covered_changed_lines.toLocaleString()} of {plural(covTotal, "changed line")}
              </strong>{" "}
              ran in tests.
            </>
          )}
          {cov?.status !== "available" && (cov?.stale_sources?.length ?? 0) > 0 && (
            <> The coverage report is older than the edits, so it was left out.</>
          )}
          {m.compactions > 0 && <> Context was compacted {m.compactions === 1 ? "once" : `${m.compactions} times`}.</>}
        </p>
      </div>
    </header>
  );
}

function Problem({ message, onRetry }: { message: string; onRetry: () => void }) {
  if (message === NO_KEY) {
    return (
      <div className="empty">
        <h1>Open this page from the link that holdback watch printed</h1>
        <p>
          The link holds a key that only this start of <code>holdback watch</code> accepts, so a link from an earlier
          start no longer works.
        </p>
      </div>
    );
  }
  const noSession = /transcript found/.test(message);
  return (
    <div className="empty">
      <h1>{noSession ? "No agent session found for this repository" : "This session could not be read"}</h1>
      {noSession ? (
        <p>
          Run Claude Code, Codex or OpenCode in this repository, then refresh. To open one transcript directly, start{" "}
          <code>holdback watch --session PATH</code>.
        </p>
      ) : (
        <p>{message}</p>
      )}
      <button type="button" className="btn" onClick={onRetry}>
        Try again
      </button>
    </div>
  );
}

export default function App() {
  const [sessions, setSessions] = useState<SessionItem[]>([]);
  const [session, setSession] = useState("");
  const [repo, setRepo] = useState("");
  const [audit, setAudit] = useState<AuditPayload | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [live, setLive] = useState(false);
  const [busy, setBusy] = useState(false);
  const [notes, setNotes] = useState<string[]>([]);
  const [packet, setPacket] = useState<{ key: string; text: string } | null>(null);
  const [copyState, setCopyState] = useState<CopyState>("idle");
  const [focusFile, setFocusFile] = useState<string | null>(null);
  const [openTurns, setOpenTurns] = useState<Record<number, boolean>>({});
  const request = useRef(0);

  const loadAudit = useCallback(async (path: string) => {
    const mine = ++request.current;
    try {
      const res = await api(`/api/audit${path ? `?session=${encodeURIComponent(path)}` : ""}`);
      const data = await res.json();
      if (mine !== request.current) return;
      if (res.ok) {
        setAudit(data as AuditPayload);
        setError(null);
      } else if (res.status === 401) {
        setAudit(null);
        setError(NO_KEY);
      } else {
        setError(data.error || "holdback could not read this session.");
      }
    } catch {
      if (mine === request.current) setError("Cannot reach holdback watch. Check that it is still running.");
    } finally {
      if (mine === request.current) setLoading(false);
    }
  }, []);

  const loadSessions = useCallback(async () => {
    try {
      const data = (await (await api("/api/sessions")).json()) as SessionsResponse;
      setSessions(data.sessions ?? []);
      setRepo(data.repo ?? "");
      return data.pinned || data.sessions?.[0]?.path || "";
    } catch {
      return "";
    }
  }, []);

  useEffect(() => {
    (async () => {
      const first = await loadSessions();
      setSession(first);
      await loadAudit(first);
    })();
  }, [loadSessions, loadAudit]);

  useEffect(() => {
    if (!live) return;
    const id = window.setInterval(() => {
      if (!document.hidden) loadAudit(session);
    }, LIVE_INTERVAL_MS);
    return () => window.clearInterval(id);
  }, [live, session, loadAudit]);

  const repoPath = audit?.repo || repo;
  useEffect(() => {
    document.title = repoPath ? `${basename(repoPath)}: holdback watch` : "holdback watch";
  }, [repoPath]);

  const refresh = async () => {
    setLoading(true);
    const first = await loadSessions();
    const path = session || first;
    if (!session) setSession(path);
    await loadAudit(path);
  };

  const changeSession = (path: string) => {
    setSession(path);
    setAudit(null);
    setError(null);
    setNotes([]);
    setPacket(null);
    setCopyState("idle");
    setFocusFile(null);
    setOpenTurns({});
    setLoading(true);
    loadAudit(path);
  };

  const toggleLock = async (unit: SemanticUnit) => {
    const locked = audit?.locks.some((l) => l.id === unit.id);
    setBusy(true);
    try {
      const data = locked
        ? await postJson("/api/unlock", { id: unit.id, session })
        : await postJson("/api/lock", {
            id: unit.id,
            files: unit.files,
            note: `Reviewed in holdback watch (${unit.title})`,
            session,
          });
      setAudit(data as AuditPayload);
      setError(null);
    } catch (e) {
      setError(e instanceof Error ? e.message : "The lock could not be changed.");
    } finally {
      setBusy(false);
    }
  };

  // The packet is fetched ahead of the click, so the copy happens inside the click the browser allows it in.
  const packetKey = useMemo(
    () => (audit ? JSON.stringify([session, audit.alerts, audit.locks, notes]) : ""),
    [session, audit, notes]
  );
  const fetchPacket = useCallback(
    async () => (await postJson("/api/steer", { session, rejections: notes })).packet as string,
    [session, notes]
  );
  useEffect(() => {
    if (!packetKey) return;
    let current = true;
    fetchPacket()
      .then((text) => current && setPacket({ key: packetKey, text }))
      .catch(() => {});
    return () => {
      current = false;
    };
  }, [packetKey, fetchPacket]);

  const copyPacket = async () => {
    let text: string;
    try {
      text = packet?.key === packetKey ? packet.text : await fetchPacket();
    } catch (e) {
      setError(e instanceof Error ? e.message : "The instructions could not be prepared.");
      return;
    }
    try {
      await navigator.clipboard.writeText(text);
      setCopyState("copied");
      window.setTimeout(() => setCopyState("idle"), 2000);
    } catch {
      // Some browsers and embedded views refuse clipboard writes. The preview opens so the text can be selected.
      setPacket({ key: packetKey, text });
      setCopyState("blocked");
    }
  };

  const focus: FileFocus = useMemo(
    () => ({
      file: focusFile,
      toggle: (path) => {
        if (focusFile === path) {
          setFocusFile(null);
          return;
        }
        // Open every turn that edited the file, including ones the reader closed.
        const turns = audit?.turns.filter((t) => t.timeline.some((s) => s.kind === "edit" && s.label === path)) ?? [];
        setOpenTurns((prev) => ({ ...prev, ...Object.fromEntries(turns.map((t) => [t.turn, true])) }));
        setFocusFile(path);
      },
    }),
    [focusFile, audit]
  );

  useEffect(() => {
    if (!focusFile) return;
    const calm = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    document
      .querySelector(`[data-file="${CSS.escape(focusFile)}"]`)
      ?.scrollIntoView({ block: "center", behavior: calm ? "auto" : "smooth" });
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && setFocusFile(null);
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [focusFile]);

  const hunks = useMemo(() => indexHunks(audit?.file_diffs ?? {}), [audit]);
  const lockedIds = useMemo(() => new Set((audit?.locks ?? []).map((l) => l.id)), [audit]);

  // A7 and lock findings are not in a turn's own list, so findings are grouped from the session's list.
  const { byTurn, sessionFindings } = useMemo(() => {
    const byTurn = new Map<number, Finding[]>();
    const sessionFindings: Finding[] = [];
    const listed = new Set(audit?.turns.map((t) => t.turn));
    for (const alert of audit?.alerts ?? []) {
      const finding = describeFinding(alert);
      if (listed.has(alert.turn)) byTurn.set(alert.turn, [...(byTurn.get(alert.turn) ?? []), finding]);
      else sessionFindings.push(finding);
    }
    const rank = (f: Finding) => (f.alert.severity === "high" ? 0 : 1);
    for (const list of [...byTurn.values(), sessionFindings]) list.sort((a, b) => rank(a) - rank(b));
    return { byTurn, sessionFindings };
  }, [audit]);

  const flagged = audit?.turns.filter((t) => byTurn.has(t.turn)) ?? [];
  const clean = audit?.turns.filter((t) => !byTurn.has(t.turn)) ?? [];
  const anyFlagged = flagged.length > 0 || sessionFindings.length > 0;

  const renderTurns = (turns: typeof flagged) =>
    turns.map((t) => {
      const findings = byTurn.get(t.turn) ?? [];
      return (
        <Turn
          key={t.turn}
          turn={t}
          findings={findings}
          hunks={hunks}
          open={openTurns[t.turn] ?? findings.length > 0}
          onToggle={() => setOpenTurns((prev) => ({ ...prev, [t.turn]: !(prev[t.turn] ?? findings.length > 0) }))}
          focus={focus}
          onAddNote={(note) => setNotes((prev) => [...prev, note])}
        />
      );
    });

  return (
    <>
      <header className="topbar">
        <span className="brand" title={audit?.version ? `holdback ${audit.version}` : undefined}>
          holdback
        </span>
        {repoPath && (
          <span className="repo" title={repoPath}>
            {basename(repoPath)}
          </span>
        )}
        {sessions.length > 0 && (
          <label className="session-pick">
            <span className="sr-only">Session</span>
            <select value={session} onChange={(e) => changeSession(e.target.value)}>
              {sessions.map((s) => (
                <option key={s.path} value={s.path}>
                  {sessionLabel(s)}
                </option>
              ))}
            </select>
          </label>
        )}
        <div className="topbar-actions">
          <button
            type="button"
            className="btn btn-small"
            aria-pressed={live}
            title="Refresh every 5 seconds while the agent works"
            onClick={() => setLive(!live)}
          >
            <span className="live-dot" aria-hidden />
            Live
          </button>
          <button type="button" className="icon-btn" aria-label="Refresh" title="Refresh" onClick={refresh}>
            <RefreshCw size={15} className={loading ? "spin" : undefined} aria-hidden />
          </button>
        </div>
      </header>

      {!audit ? (
        <div className="page page-single">
          {loading ? (
            <div className="skeleton" role="status" aria-label="Reading the session">
              <div />
              <div />
              <div />
            </div>
          ) : (
            <Problem message={error ?? "No session is loaded."} onRetry={refresh} />
          )}
        </div>
      ) : (
        <div className="page">
          <main className="report">
            {error && (
              <div className="banner" role="alert">
                <CircleAlert size={16} aria-hidden />
                <span>{error}</span>
                <button type="button" className="icon-btn" aria-label="Dismiss" onClick={() => setError(null)}>
                  <X size={14} aria-hidden />
                </button>
              </div>
            )}

            <Verdict audit={audit} flaggedTurns={flagged.length} sessionFindings={sessionFindings.length} />

            {anyFlagged && (
              <section aria-labelledby="flagged-heading">
                <h2 id="flagged-heading" className="group-heading">
                  Needs another look
                </h2>
                <div className="turns turns-apart">
                  {sessionFindings.length > 0 && (
                    <section className="turn" aria-label="Across the session">
                      <h3 className="turn-flat">Across the session</h3>
                      <div className="turn-body">
                        <FindingList findings={sessionFindings} focus={focus} />
                      </div>
                    </section>
                  )}
                  {renderTurns(flagged)}
                </div>
              </section>
            )}

            {clean.length > 0 && (
              <section aria-labelledby="clean-heading">
                <h2 id="clean-heading" className="group-heading">
                  {anyFlagged ? "No findings" : "Turns"}
                </h2>
                <div className="turns">{renderTurns(clean)}</div>
              </section>
            )}

            {audit.turns.length > 0 && audit.turns.length < audit.metrics.total_turns && (
              <p className="quiet-line">
                {audit.turns.length} of {plural(audit.metrics.total_turns, "turn")} shown. The rest made no edits and ran no
                checks.
              </p>
            )}
          </main>

          <Rail
            audit={audit}
            lockedIds={lockedIds}
            busy={busy}
            onToggleLock={toggleLock}
            focus={focus}
            notes={notes}
            onAddNote={(note) => setNotes((prev) => [...prev, note])}
            onRemoveNote={(index) => setNotes((prev) => prev.filter((_, i) => i !== index))}
            packet={packet?.text ?? null}
            copyState={copyState}
            onCopy={copyPacket}
          />
        </div>
      )}
    </>
  );
}
