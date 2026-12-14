import { useLayoutEffect, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Check, CircleAlert, Keyboard, RefreshCw, RotateCw, TriangleAlert, X } from "lucide-react";
import type { ApiError, AuditPayload, Evidence, SemanticUnit, SessionItem, SessionsResponse } from "./types";
import { basename, buildLead, describeFinding, groupFindings, harnessName, indexHunks, plural, unitName, type Note, type Panel } from "./model";
import { FilePath, type FileFocus, type NoteDraft } from "./parts";
import { Turn } from "./Turn";
import { ReviewNotes } from "./ReviewNotes";
import { FileBrowser, Sections, SessionPicker, Shortcuts, Wordmark, WrapButton } from "./Workspace";
import { EvidenceProblem, GroupList, Heading, LeadView, type ReviewActions } from "./Answer";

const LIVE_INTERVAL_MS = 5000;
const NO_NOTES: Note[] = [];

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
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const [notesBySession, setNotesBySession] = useState<Record<string, Note[]>>({});
  const [selected, setSelected] = useState<Panel>({ kind: "review" });
  const [notesMode, setNotesMode] = useState<"notes" | "preview" | null>(null);
  const [help, setHelp] = useState(false);
  const [wrap, setWrap] = useState(() => window.matchMedia("(max-width: 900px)").matches);
  const [openTurns, setOpenTurns] = useState<Record<number, boolean>>({});
  const [jump, setJump] = useState<string | null>(null);
  const [notice, setNotice] = useState("");
  // Every request that replaces the report takes a number; an answer to an older one is dropped.
  const seq = useRef(0);
  const inflight = useRef(false);
  const sessionSeq = useRef(0);
  const marked = useRef(false);
  const reviewPositions = useRef(new Map<string, { y: number; folded: string[]; details: boolean }>());

  useEffect(() => {
    const narrow = window.matchMedia("(max-width: 900px)");
    const resize = () => setWrap(narrow.matches);
    narrow.addEventListener("change", resize);
    return () => narrow.removeEventListener("change", resize);
  }, []);

  useEffect(() => {
    if (!notice) return;
    const timer = window.setTimeout(() => setNotice(""), 2000);
    return () => window.clearTimeout(timer);
  }, [notice]);

  const loadAudit = useCallback(async (path: string, manual = false) => {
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
        const at = Date.now();
        if (manual && mine === seq.current) setNotice(`Updated ${clock(at)}`);
        settle(() => ({ kind: "report", audit: data as AuditPayload, at, stale: null }));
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
      if (!document.hidden && !inflight.current && !busy) loadAudit(session);
    }, LIVE_INTERVAL_MS);
    return () => window.clearInterval(id);
  }, [live, session, busy, loadAudit]);

  const audit = view.kind === "report" ? view.audit : null;
  const stale = view.kind === "report" ? view.stale : null;
  // a stale report shows no verdict as current: a clean turn of the last report reads "Not judged"
  const judged = audit?.evidence?.status === "complete" && !stale;
  const blocked = stale ? "Off until a refresh succeeds: the report on screen may be out of date." : null;

  const repoPath = view.kind === "no_key" ? "" : audit?.repo || repo;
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
    setNotice("");
    setPending(true);
    const before = seq.current;
    const listed = await loadSessions();
    // A session switch, lock or live read started while the list loaded is newer than this refresh.
    if (seq.current !== before) return;
    const path = session || listed || "";
    if (!session && path) setSession(path);
    await loadAudit(path, true);
  };

  const changeSession = (path: string) => {
    setSession(path);
    setNotice("");
    setNotesMode(null);
    setView({ kind: "loading" });
    setActionError(null);
    reviewPositions.current.clear();
    setSelected({ kind: "review" });
    window.scrollTo(0, 0);
    setOpenTurns({});
    loadAudit(path);
  };

  // Notes stay with their session, so switching away and back keeps what was not sent yet.
  const notes = notesBySession[session] ?? NO_NOTES;
  const updateNotes = (change: (prev: Note[]) => Note[]) =>
    setNotesBySession((prev) => ({ ...prev, [session]: change(prev[session] ?? NO_NOTES) }));
  const draftFor = (scope: "session" | "file" | "turn", label = ""): NoteDraft => {
    const id = JSON.stringify([session, scope, label]);
    const text = drafts[id] ?? "";
    const setText = (value: string) => setDrafts((prev) => ({ ...prev, [id]: value }));
    return {
      text,
      setText,
      add: () => {
        if (!text.trim()) return;
        const note = { text: text.trim(), scope, label };
        updateNotes((prev) => [...prev, note]);
        if (scope !== "session") setNotice("Note added");
        setText("");
      },
    };
  };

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
        setNotice(locked ? "Group unlocked" : `Locked ${plural(unit.files.length, "file")}`);
        setView({ kind: "report", audit: data as AuditPayload, at: Date.now(), stale: null });
        setPending(false);
        inflight.current = false;
      }
    } catch (e) {
      if (mine !== seq.current) return;
      setActionError(`The lock could not be changed: ${message(e, UNREACHABLE)}`);
      // The lock request replaced any refresh in flight, so read the session again.
      loadAudit(session);
    } finally {
      setBusy(false);
    }
  };

  const current = sessions.find((item) => item.path === session);
  const complete = audit?.evidence?.status === "complete";
  const groups = useMemo(() => groupFindings(audit?.alerts ?? []), [audit]);
  const active = groups.find((g) => g.id === selected.id) ?? groups[0];
  const panel: Panel = selected.kind === "review" ? { kind: "review", id: complete ? active?.id : undefined } : selected;
  const navigate = (next: Panel, target = "report") => {
    if (panel.kind === "review" && complete && active) {
      const folded = Array.from(document.querySelectorAll<HTMLElement>(".change:has(.change-body[inert])"), (el) => el.dataset.change!);
      reviewPositions.current.set(active.id, {
        y: window.scrollY, folded, details: !!document.querySelector(".finding-details[open]"),
      });
    }
    if (next.kind === "file" || selected.kind === "file") setOpenTurns({});
    if (next.kind === "file" && !next.path) {
      const units = audit?.semantic_units ?? [];
      const related = active?.files.find((path) => units.some((unit) => unit.files.includes(path)));
      next = { kind: "file", path: related ?? units[0]?.files[0] };
    }
    setSelected({ ...next, id: next.id ?? active?.id });
    setJump(target);
  };
  const file = panel.kind === "file" ? panel.path ?? null : null;
  const focus: FileFocus = {
    file,
    show: (path) => navigate({ kind: "file", path }, "file-detail"),
  };

  useEffect(() => {
    if (!audit) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey || event.isComposing ||
          document.querySelector("dialog[open]") || (event.target instanceof HTMLElement &&
          (event.target.isContentEditable || event.target.closest("input, textarea, select")))) return;
      const key = event.key.toLowerCase();
      if (key === "?") setHelp(true);
      else if (key === "n") setNotesMode("notes");
      else if (key === "1") navigate({ kind: "review" });
      else if (key === "2" && audit.semantic_units.length) navigate({ kind: "file" });
      else if (key === "3" && audit.turns.length) navigate({ kind: "timeline" });
      else if (complete && selected.kind === "review" && (key === "j" || key === "k")) {
        const next = groups[groups.indexOf(active) + (key === "j" ? 1 : -1)];
        if (next) navigate({ kind: "review", id: next.id });
      } else return;
      event.preventDefault();
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  });

  // Moves the reader to a turn or section after it renders, and puts keyboard focus there too.
  useLayoutEffect(() => {
    if (!jump) return;
    const el = document.getElementById(jump);
    if (el) {
      const calm = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
      if (jump === "report") {
        const saved = panel.kind === "review" && active && reviewPositions.current.get(active.id);
        window.scrollTo(0, saved ? saved.y : 0);
      }
      else el.scrollIntoView({ block: "start", behavior: calm ? "auto" : "smooth" });
      const target = jump.startsWith("turn-") ? el.querySelector<HTMLElement>(".turn-head") ?? el : el;
      target.focus({ preventScroll: true });
      if (jump.startsWith("step-")) {
        el.classList.remove("reached");
        void el.offsetWidth;
        el.classList.add("reached");
      }
    }
    setJump(null);
  }, [jump]);
  const showTurn = (turn: number, step?: number) => {
    navigate({ kind: "timeline" }, step === undefined ? `turn-${turn}` : `step-${turn}-${step}`);
    setOpenTurns((prev) => ({ ...prev, [turn]: true }));
  };

  const hunks = useMemo(() => indexHunks(audit?.file_diffs ?? {}, audit?.uncovered_rows), [audit]);
  const lockedIds = useMemo(() => new Set((audit?.locks ?? []).map((l) => l.id)), [audit]);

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
    draftFor: (file) => draftFor("file", file),
  };

  const turns = audit?.turns.filter((t) => !file || t.timeline.some((s) => s.kind === "edit" && s.label === file)) ?? [];
  const turnsSection = audit && turns.length > 0 && (
    <section aria-labelledby="turns-heading">
      <div className="section-heading section-head">
        {panel.kind === "timeline"
          ? <h1 id="turns-heading">Session timeline</h1>
          : <h2 id="turns-heading">{file ? "File history" : "Turns"}</h2>}
        {audit.metrics.code_edit_events > 0 && <WrapButton wrap={wrap} onWrap={() => setWrap(!wrap)} />}
      </div>
      {!file && (
        <p className="section-note">
          {audit.metrics.code_edit_events > 0
            ? `${plural(audit.metrics.unique_code_files, "file")} edited in ${plural(audit.metrics.code_edit_turns, "turn")} · ${plural(audit.metrics.total_tool_calls, "tool call")} · ${plural(audit.metrics.check_events, "check run")}`
            : `${plural(audit.metrics.total_turns, "turn")} · ${plural(audit.metrics.total_tool_calls, "tool call")} · No edits`}
          {audit.coverage?.status === "available" &&
            audit.coverage.covered_changed_lines + audit.coverage.uncovered_changed_lines > 0 &&
            ` · ${audit.coverage.covered_changed_lines} of ${plural(audit.coverage.covered_changed_lines + audit.coverage.uncovered_changed_lines, "changed line")} tested`}
          {audit.coverage?.status !== "available" && panel.kind === "timeline" && audit.metrics.code_edit_events > 0 &&
            " · Coverage unknown"}
          {audit.coverage?.status === "available" && !!audit.coverage.missing_files?.length &&
            ` · Coverage unknown for ${plural(audit.coverage.missing_files.length, "file")}`}
          {!!audit.coverage?.stale_sources?.length && " · Older coverage reports excluded"}
          {audit.turns.length < audit.metrics.total_turns &&
            ` · ${audit.turns.length} of ${plural(audit.metrics.total_turns, "turn")} shown. Other turns had no edits or checks.`}
        </p>
      )}
      <div className="turns" key={file ?? ""}>
        {turns.map((t) => (
          <Turn
            key={t.turn}
            turn={t}
            claims={claimsByTurn.get(t.turn) ?? []}
            judged={judged}
            hunks={hunks}
            open={openTurns[t.turn] ?? !!file}
            onToggle={() => setOpenTurns((prev) => ({ ...prev, [t.turn]: !(prev[t.turn] ?? !!file) }))}
            focus={focus}
            draft={draftFor("turn", `Turn ${t.turn}`)}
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
      if (!audit) break;
      if (panel.kind === "file") {
        const unit = file ? actions.unitOf(file) : undefined;
        const cov = file ? audit.coverage?.files[file] : null;
        const related = audit.semantic_units.filter((u) => unit?.related_units.includes(u.id));
        body = (
          <div className="files-view">
            <FileBrowser audit={audit} file={file} onFile={focus.show} lockedIds={lockedIds} judged={judged} />
            <section id="file-detail" tabIndex={-1}>
              {file ? (
                <>
                  <header className="file-review" key={file}>
                    <div className="unit-meta">
                      <h1><FilePath path={file} /></h1>
                      {unit && (
                        <button className="btn" disabled={busy || !!blocked} onClick={() => toggleLock(unit)}
                          aria-label={lockedIds.has(unit.id) ? "Unlock group" : "Lock group"}
                          title={lockedIds.has(unit.id) ? "Stop watching this group" : `Flag future changes to ${unit.title}`}>
                          {lockedIds.has(unit.id) ? "Unlock" : "Lock"} {unitName(unit).name}
                          <span className="hint">({plural(unit.files.length, "file")})</span>
                        </button>
                      )}
                    </div>
                    {unit && unit.symbols.length > 0 && <p>Touches <code>{unit.symbols.join(", ")}</code></p>}
                    {related.length > 0 && <p>Shares a module with {related.map((u) => u.title).join(", ")}</p>}
                    {cov && audit.coverage?.status === "available" ? (
                      <p>{plural(cov.covered.length, "changed line")} tested · {plural(cov.uncovered.length, "line")} untested</p>
                    ) : <p>Coverage unknown for this file.</p>}
                  </header>
                  {turnsSection || <p>No edits to this file appear in the recorded timeline.</p>}
                </>
              ) : (
                <>
                  <h1>Changed files</h1>
                  <p className="subtitle">Select a file to see each edit in context. Lock a group to flag later changes.</p>
                  {turnsSection}
                </>
              )}
            </section>
          </div>
        );
      } else if (panel.kind === "timeline") {
        body = turnsSection || <p>No turns to show.</p>;
      } else if (!complete) {
        body = groups.length > 0 && (
          <GroupList id="read-findings" title="Findings in the readable portion" groups={groups}
            turns={audit.turns} focus={focus} onShowTurn={showTurn} />
        );
      } else if (active) {
        body = (
          <LeadView key={active.id} lead={buildLead(active, audit)} hunks={hunks} focus={focus}
            saved={reviewPositions.current.get(active.id)}
            agent={current ? harnessName(current.harness) : "Agent"} groups={groups} actions={actions} onShowTurn={showTurn} wrap={wrap} onWrap={() => setWrap(!wrap)}
            onSelect={(group) => navigate({ kind: "review", id: group.id })} />
        );
      } else if (audit.metrics.code_edit_events === 0) {
        body = (
          <Heading tone="muted" title="No code edits recorded">
            holdback saw {plural(audit.metrics.total_turns, "turn")} and {plural(audit.metrics.total_tool_calls, "tool call")}.
          </Heading>
        );
      } else {
        body = (
          <Heading tone={stale || audit.coverage?.status !== "available" || audit.coverage.missing_files?.length ? "muted" : "ok"}
            title={stale ? "No issues detected in the last report" : "No issues detected"}>
            {audit.coverage?.status !== "available"
              ? "Coverage unknown. Check whether the tests exercised the changed code."
              : "Review the changed files before accepting the edits."}
          </Heading>
        );
      }
  }

  return (
    <>
      <header className="topbar">
        <div className="frame">
          <div className="identity">
            <Wordmark version={audit?.version} />
            {repoPath && <SessionPicker repo={repoPath} session={session} sessions={sessions} onChange={changeSession} />}
          </div>
          {audit && <Sections audit={audit} panel={panel} onSelect={navigate} />}
          <div className="topbar-actions">
            <div className="refresh-tools">
              {audit && (
                <button className="icon-btn help" aria-label="Keyboard shortcuts" title="Keyboard shortcuts (?)" onClick={() => setHelp(true)}>
                  <Keyboard size={17} />
                </button>
              )}
              <button className={`icon-btn${stale ? " tone-danger" : ""}`} aria-label="Refresh"
                title={view.kind === "report" ? `Refresh · Last updated ${clock(view.at)}` : "Refresh"}
                onClick={refresh} disabled={busy} aria-busy={pending}>
                {stale ? <TriangleAlert size={17} /> : <RefreshCw size={16} className={pending ? "spin" : undefined} />}
              </button>
              <button className="live" aria-pressed={live} title="Refresh every 5 seconds" onClick={() => setLive(!live)}>
                <span className="live-dot" aria-hidden />Live
              </button>
            </div>
            {audit && <ReviewNotes audit={audit} mode={notesMode} onMode={setNotesMode}
              blocked={blocked} notes={notes} draft={draftFor("session")}
              onRemoveNote={(index) => updateNotes((prev) => prev.filter((_, i) => i !== index))}
              groups={groups} issue={complete && panel.kind === "review" ? active : undefined} key={session} />}
          </div>
        </div>
      </header>
      {help && <Shortcuts onClose={() => setHelp(false)} />}
      {audit && notice && !notesMode && (
        <div role="status" className="toast" key={notice}><Check size={16} />{notice}</div>
      )}
      <main className={`frame report${wrap ? " wrap" : ""}`} id="report" tabIndex={-1} key={JSON.stringify([session, panel.kind])}>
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
        {audit && !complete && (
          <div className="incomplete" role="alert">
            {panel.kind === "review" ? <h1>This session cannot be judged</h1> : <strong>This session cannot be judged</strong>}
            <p>holdback could only read part of the session. Check the missing evidence before accepting the changes.</p>
            <EvidenceProblem evidence={audit.evidence ?? { status: "incomplete", issues: [], recovery: null }} />
          </div>
        )}
        {body}
        {audit && complete && panel.kind === "review" && !active && turnsSection}
      </main>
    </>
  );
}
