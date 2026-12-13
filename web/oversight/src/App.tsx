import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { CircleAlert, RefreshCw, RotateCw, TriangleAlert, X } from "lucide-react";
import type { ApiError, AuditPayload, Evidence, SemanticUnit, SessionItem, SessionsResponse } from "./types";
import { answer, basename, describeFinding, indexHunks, plural, sessionLabel } from "./model";
import { InlineCode, type FileFocus } from "./parts";
import { Turn } from "./Turn";
import { Rail, type CopyState, type Packet } from "./Rail";
import { EvidenceProblem, GroupList, Heading, LeadView, type ReviewActions } from "./Answer";

const LIVE_INTERVAL_MS = 5000;
const NO_NOTES: string[] = [];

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
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(data.error || `${url} answered ${res.status}`);
  return data;
}

const message = (e: unknown, fallback: string) => (e instanceof Error && e.message ? e.message : fallback);
const clock = (t: number) => new Date(t).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
const UNREACHABLE = "Cannot reach holdback watch. Check that it is still running.";

/** What the page can say about the selected session. A report that a refresh failed to renew is stale. */
type View =
  | { kind: "loading" }
  | { kind: "no_key" }
  | { kind: "no_session" }
  | { kind: "failed"; message: string }
  | { kind: "unreadable"; message: string; evidence: Evidence }
  | { kind: "report"; audit: AuditPayload; at: number; stale: { message: string; at: number } | null };

/** A failed refresh keeps the last report of this session, marked stale. Without one there is nothing to keep. */
const failRefresh = (prev: View, text: string): View =>
  prev.kind === "report" ? { ...prev, stale: { message: text, at: Date.now() } } : { kind: "failed", message: text };

function Skeleton() {
  return (
    <div className="skeleton" role="status" aria-label="Reading the session">
      <div />
      <div />
      <div />
    </div>
  );
}

export default function App() {
  const [sessions, setSessions] = useState<SessionItem[]>([]);
  const [repo, setRepo] = useState("");
  const [session, setSession] = useState("");
  const [view, setView] = useState<View>({ kind: "loading" });
  const [pending, setPending] = useState(true);
  const [live, setLive] = useState(false);
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [notesBySession, setNotesBySession] = useState<Record<string, string[]>>({});
  const [packet, setPacket] = useState<{ key: string; value: Packet }>({ key: "", value: null });
  const [packetTry, setPacketTry] = useState(0);
  const [copyState, setCopyState] = useState<CopyState>({ kind: "idle" });
  const [focusFile, setFocusFile] = useState<string | null>(null);
  const [openTurns, setOpenTurns] = useState<Record<number, boolean>>({});
  const [jump, setJump] = useState<string | null>(null);
  // Every request that replaces the report takes a number; an answer to an older one is dropped.
  const seq = useRef(0);
  const inflight = useRef(false);
  const sessionSeq = useRef(0);
  const marked = useRef(false);

  const loadAudit = useCallback(async (path: string) => {
    const mine = ++seq.current;
    inflight.current = true;
    setPending(true);
    const settle = (next: (prev: View) => View) => {
      if (mine !== seq.current) return;
      setView(next);
      setPending(false);
      inflight.current = false;
    };
    try {
      const res = await api(`/api/audit${path ? `?session=${encodeURIComponent(path)}` : ""}`);
      const data = await res.json().catch(() => null);
      if (res.ok && data) {
        settle(() => ({ kind: "report", audit: data as AuditPayload, at: Date.now(), stale: null }));
        return;
      }
      const body = (data ?? {}) as ApiError;
      const evidence = body.evidence;
      if (res.status === 401) settle(() => ({ kind: "no_key" }));
      else if (evidence?.status === "unreadable") settle(() => ({ kind: "unreadable", message: body.error ?? "", evidence }));
      else if (/transcript found/.test(body.error ?? "")) settle(() => ({ kind: "no_session" }));
      else settle((prev) => failRefresh(prev, body.error || `holdback watch answered ${res.status}.`));
    } catch {
      settle((prev) => failRefresh(prev, UNREACHABLE));
    }
  }, []);

  const loadSessions = useCallback(async () => {
    const mine = ++sessionSeq.current;
    try {
      const res = await api("/api/sessions");
      if (!res.ok) return null;
      const data = (await res.json()) as SessionsResponse;
      if (mine !== sessionSeq.current) return null;
      setSessions(data.sessions ?? []);
      setRepo(data.repo ?? "");
      return data.pinned || data.sessions?.[0]?.path || "";
    } catch {
      return null;
    }
  }, []);

  useEffect(() => {
    (async () => {
      const first = (await loadSessions()) ?? "";
      setSession(first);
      await loadAudit(first);
    })();
  }, [loadSessions, loadAudit]);

  useEffect(() => {
    if (!live) return;
    const id = window.setInterval(() => {
      if (!document.hidden && !inflight.current) loadAudit(session);
    }, LIVE_INTERVAL_MS);
    return () => window.clearInterval(id);
  }, [live, session, loadAudit]);

  const audit = view.kind === "report" ? view.audit : null;
  const stale = view.kind === "report" ? view.stale : null;
  // a stale report shows no verdict as current: a clean turn of the last report reads "Not judged"
  const judged = audit?.evidence?.status === "complete" && !stale;
  const blocked = stale ? "Off until a refresh succeeds: the report on screen may be out of date." : null;

  const repoPath = audit?.repo || repo;
  useEffect(() => {
    document.title = repoPath ? `${basename(repoPath)}: holdback watch` : "holdback watch";
  }, [repoPath]);

  // Time to the first report on screen, read with performance.getEntriesByName.
  useEffect(() => {
    if (view.kind !== "report" || marked.current) return;
    marked.current = true;
    requestAnimationFrame(() => setTimeout(() => performance.mark("holdback:first-evidence")));
  }, [view]);

  const refresh = async () => {
    setPending(true);
    const before = seq.current;
    const listed = await loadSessions();
    // A session switch, lock or live read started while the list loaded is newer than this refresh.
    if (seq.current !== before) return;
    const path = session || listed || "";
    if (!session && path) setSession(path);
    await loadAudit(path);
  };

  const changeSession = (path: string) => {
    setSession(path);
    setView({ kind: "loading" });
    setActionError(null);
    setCopyState({ kind: "idle" });
    setFocusFile(null);
    setOpenTurns({});
    loadAudit(path);
  };

  // Notes stay with their session, so switching away and back keeps what was not sent yet.
  const notes = notesBySession[session] ?? NO_NOTES;
  const updateNotes = (change: (prev: string[]) => string[]) =>
    setNotesBySession((prev) => ({ ...prev, [session]: change(prev[session] ?? NO_NOTES) }));
  const addNote = (note: string) => updateNotes((prev) => [...prev, note]);

  const toggleLock = async (unit: SemanticUnit) => {
    if (!audit || stale) return;
    const locked = audit.locks.some((l) => l.id === unit.id);
    setBusy(true);
    setActionError(null);
    const mine = ++seq.current;
    try {
      const data = locked
        ? await postJson("/api/unlock", { id: unit.id, session })
        : await postJson("/api/lock", { id: unit.id, files: unit.files, note: `Reviewed in holdback watch (${unit.title})`, session });
      if (mine === seq.current) {
        setView({ kind: "report", audit: data as AuditPayload, at: Date.now(), stale: null });
        setPending(false);
        inflight.current = false;
      }
    } catch (e) {
      setActionError(`The lock could not be changed: ${message(e, UNREACHABLE)}`);
      // The lock request replaced any refresh in flight, so read the session again.
      if (mine === seq.current) loadAudit(session);
    } finally {
      setBusy(false);
    }
  };

  // The packet is fetched ahead of the click, so the copy happens inside the click the browser allows it in.
  const packetKey = useMemo(
    () => (audit && !stale ? JSON.stringify([session, audit.alerts, audit.locks, notes]) : ""),
    [session, audit, stale, notes]
  );
  const fetchPacket = useCallback(
    async () => (await postJson("/api/steer", { session, rejections: notes })).packet as string,
    [session, notes]
  );
  useEffect(() => {
    if (!packetKey) return;
    let current = true;
    setCopyState({ kind: "idle" });
    fetchPacket()
      .then((text) => current && setPacket({ key: packetKey, value: { text, error: null } }))
      .catch((e) => current && setPacket({ key: packetKey, value: { text: null, error: message(e, UNREACHABLE) } }));
    return () => {
      current = false;
    };
  }, [packetKey, fetchPacket, packetTry]);
  const packetNow: Packet = packet.key === packetKey ? packet.value : null;

  const copyPacket = async () => {
    if (stale) return;
    let text: string;
    try {
      text = packetNow?.text ?? (await fetchPacket());
    } catch (e) {
      setCopyState({ kind: "failed", message: message(e, UNREACHABLE) });
      return;
    }
    try {
      await navigator.clipboard.writeText(text);
      setCopyState({ kind: "copied" });
      window.setTimeout(() => setCopyState((s) => (s.kind === "copied" ? { kind: "idle" } : s)), 2500);
    } catch {
      // Some browsers and embedded views refuse clipboard writes. The preview opens so the text can be selected.
      setPacket({ key: packetKey, value: { text, error: null } });
      setCopyState({ kind: "blocked" });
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
      .querySelector(`.turns [data-file="${CSS.escape(focusFile)}"]`)
      ?.scrollIntoView({ block: "center", behavior: calm ? "auto" : "smooth" });
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && setFocusFile(null);
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [focusFile]);

  // Moves the reader to a turn or section after it renders, and puts keyboard focus there too.
  useEffect(() => {
    if (!jump) return;
    const el = document.getElementById(jump);
    if (el) {
      const calm = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
      el.scrollIntoView({ block: "start", behavior: calm ? "auto" : "smooth" });
      const target = el.querySelector<HTMLElement>(".turn-head") ?? el;
      target.focus({ preventScroll: true });
    }
    setJump(null);
  }, [jump]);
  const showTurn = (turn: number) => {
    setOpenTurns((prev) => ({ ...prev, [turn]: true }));
    setJump(`turn-${turn}`);
  };

  const hunks = useMemo(() => indexHunks(audit?.file_diffs ?? {}), [audit]);
  const lockedIds = useMemo(() => new Set((audit?.locks ?? []).map((l) => l.id)), [audit]);
  const result = useMemo(() => (audit ? answer(audit) : null), [audit]);
  const claimsByTurn = useMemo(() => {
    const out = new Map<number, string[]>();
    for (const a of audit?.alerts ?? []) {
      const claim = describeFinding(a).claim;
      if (claim) out.set(a.turn, [...(out.get(a.turn) ?? []), claim]);
    }
    return out;
  }, [audit]);

  const actions: ReviewActions = {
    lockBlocked: blocked,
    busy,
    unitOf: (file) => audit?.semantic_units.find((u) => u.files.includes(file)),
    lockedIds,
    onToggleLock: toggleLock,
    onAddNote: addNote,
  };

  const turnsSection = audit && audit.turns.length > 0 && (
    <section aria-labelledby="turns-heading">
      <h2 id="turns-heading" className="section-heading">
        Turns
      </h2>
      <p className="section-note">
        {audit.metrics.code_edit_events > 0
          ? `The agent changed ${plural(audit.metrics.unique_code_files, "file")} over ${plural(audit.metrics.code_edit_turns, "turn")}, with ${plural(audit.metrics.total_tool_calls, "tool call")} and ${audit.metrics.check_events === 0 ? "no check runs" : plural(audit.metrics.check_events, "check run")}.`
          : `${plural(audit.metrics.total_turns, "turn")} and ${plural(audit.metrics.total_tool_calls, "tool call")}, none of them a code edit.`}
        {audit.coverage?.status === "available" &&
          audit.coverage.covered_changed_lines + audit.coverage.uncovered_changed_lines > 0 &&
          ` ${audit.coverage.covered_changed_lines} of ${plural(audit.coverage.covered_changed_lines + audit.coverage.uncovered_changed_lines, "changed line")} ran in tests.`}
        {audit.coverage?.status !== "available" &&
          (audit.coverage?.stale_sources?.length ?? 0) > 0 &&
          " The coverage report is older than the edits, so it was left out."}
        {audit.turns.length < audit.metrics.total_turns &&
          ` ${audit.turns.length} of ${plural(audit.metrics.total_turns, "turn")} shown; the rest made no edits and ran no checks.`}
      </p>
      <div className="turns">
        {audit.turns.map((t) => (
          <Turn
            key={t.turn}
            turn={t}
            claims={claimsByTurn.get(t.turn) ?? []}
            judged={judged}
            hunks={hunks}
            open={openTurns[t.turn] ?? false}
            onToggle={() => setOpenTurns((prev) => ({ ...prev, [t.turn]: !prev[t.turn] }))}
            focus={focus}
            onAddNote={addNote}
          />
        ))}
      </div>
    </section>
  );

  let body;
  switch (view.kind) {
    case "loading":
      body = <Skeleton />;
      break;
    case "no_key":
      body = (
        <Heading tone="muted" title="Open this page from the link that holdback watch printed">
          The link holds a key that only this start of <code>holdback watch</code> accepts, so a link from an earlier start no
          longer works.
        </Heading>
      );
      break;
    case "no_session":
      body = (
        <>
          <Heading tone="muted" title="No agent session found for this repository">
            Run Claude Code, Codex or OpenCode in this repository, then refresh. To open one transcript directly, start{" "}
            <code>holdback watch --session PATH</code>.
          </Heading>
          <button type="button" className="btn answer-retry" onClick={refresh}>
            <RotateCw size={14} aria-hidden />
            Try again
          </button>
        </>
      );
      break;
    case "failed":
      body = (
        <>
          <Heading tone="danger" title="No report to show">
            {view.message}
          </Heading>
          <button type="button" className="btn answer-retry" onClick={refresh}>
            <RotateCw size={14} aria-hidden />
            Try again
          </button>
        </>
      );
      break;
    case "unreadable":
      body = (
        <>
          <Heading tone="danger" title="This session cannot be judged">
            holdback could not read it, so there is no report to trust.
          </Heading>
          <EvidenceProblem evidence={view.evidence} />
          <button type="button" className="btn answer-retry" onClick={refresh}>
            <RotateCw size={14} aria-hidden />
            Try again
          </button>
        </>
      );
      break;
    case "report":
      if (!result || !audit) break;
      if (result.kind === "incomplete") {
        body = (
          <>
            <Heading tone="danger" title="This session cannot be judged">
              holdback could not read all of it. What it read is below, but no turn here counts as verified.
            </Heading>
            <EvidenceProblem evidence={audit.evidence ?? { status: "incomplete", issues: [], recovery: null }} />
            {result.groups.length > 0 && (
              <GroupList
                id="read-findings"
                title="Findings in the part holdback could read"
                groups={result.groups}
                turns={audit.turns}
                focus={focus}
                onShowTurn={showTurn}
              />
            )}
            {turnsSection}
          </>
        );
      } else if (result.kind === "no_edits") {
        body = (
          <>
            <Heading tone="muted" title="This session changed no code">
              {plural(audit.metrics.total_turns, "turn")} and {plural(audit.metrics.total_tool_calls, "tool call")}, none of them a
              code edit.
            </Heading>
            {turnsSection}
          </>
        );
      } else if (result.kind === "no_finding") {
        body = (
          <>
            <Heading tone={stale ? "muted" : "ok"} title={stale ? "Nothing flagged in the last report" : "Nothing to flag"}>
              holdback found no edit after the last passing check, no failed check left behind and no claim the runs do not
              back. Read the diff before you accept it.
            </Heading>
            {turnsSection}
          </>
        );
      } else {
        const { lead, others } = result;
        body = (
          <>
            <Heading tone={lead.group.findings[0].alert.severity === "high" ? "danger" : "warn"} title={lead.action}>
              <InlineCode text={lead.reason} />
            </Heading>
            <LeadView
              lead={lead}
              hunks={hunks}
              focus={focus}
              actions={actions}
              others={others.reduce((n, g) => n + g.findings.length, 0)}
              onShowTurn={showTurn}
              onShowOthers={() => setJump("other-findings")}
            />
            {others.length > 0 && (
              <GroupList
                id="other-findings"
                title="Other findings"
                groups={others}
                turns={audit.turns}
                focus={focus}
                onShowTurn={showTurn}
              />
            )}
            {turnsSection}
          </>
        );
      }
  }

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
          {view.kind === "report" && (
            <span className={`sync${stale ? " tone-warn" : ""}`}>
              {stale ? (
                <>
                  <TriangleAlert size={14} aria-hidden />
                  Refresh failed
                </>
              ) : (
                `Updated ${clock(view.at)}`
              )}
            </span>
          )}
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
            <RefreshCw size={15} className={pending ? "spin" : undefined} aria-hidden />
          </button>
        </div>
      </header>

      <div className={`page${audit ? "" : " page-single"}`}>
        <main className="report">
          {stale && view.kind === "report" && (
            <div className="banner banner-stale" role="alert">
              <TriangleAlert size={16} aria-hidden />
              <span>
                <strong>Refresh failed at {clock(stale.at)}.</strong> {stale.message} This report is from {clock(view.at)} and may
                be out of date, so locking and copying are off.
              </span>
              <button type="button" className="btn btn-small" onClick={refresh}>
                <RotateCw size={13} aria-hidden />
                Try again
              </button>
            </div>
          )}
          {actionError && (
            <div className="banner" role="alert">
              <CircleAlert size={16} aria-hidden />
              <span>{actionError}</span>
              <button type="button" className="icon-btn" aria-label="Dismiss" onClick={() => setActionError(null)}>
                <X size={14} aria-hidden />
              </button>
            </div>
          )}
          {body}
        </main>

        {audit && (
          <Rail
            audit={audit}
            judged={judged}
            blocked={blocked}
            lockedIds={lockedIds}
            busy={busy}
            onToggleLock={toggleLock}
            focus={focus}
            notes={notes}
            onAddNote={addNote}
            onRemoveNote={(index) => updateNotes((prev) => prev.filter((_, i) => i !== index))}
            packet={packetNow}
            onRetryPacket={() => setPacketTry((n) => n + 1)}
            copyState={copyState}
            onCopy={copyPacket}
          />
        )}
      </div>
    </>
  );
}
