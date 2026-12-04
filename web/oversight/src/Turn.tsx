import { useState } from "react";
import { ChevronDown, ChevronRight, Plus } from "lucide-react";
import type { TimelineStep, TurnItem } from "./types";
import type { Finding, Hunk } from "./model";
import { checkResult, editCounts, plural, stepKey, turnStatus, untestedAfter } from "./model";
import { FilePath, FindingList, Status, type FileFocus } from "./parts";

function Summary({ text, claims }: { text: string; claims: string[] }) {
  const lower = text.toLowerCase();
  const claim = claims.find((c) => lower.includes(c.toLowerCase()));
  if (!claim) return <>{text}</>;
  const at = lower.indexOf(claim.toLowerCase());
  return (
    <>
      {text.slice(0, at)}
      <mark>{text.slice(at, at + claim.length)}</mark>
      {text.slice(at + claim.length)}
    </>
  );
}

function Diff({ hunks, step }: { hunks: Hunk[] | undefined; step: TimelineStep }) {
  const lines = hunks?.flatMap((h) => h.lines) ?? [];
  if (lines.length === 0) {
    return <p className="diff-note">No diff was recorded for this edit. Check the file with git diff.</p>;
  }
  const counts = editCounts(step);
  const cut = counts !== null && counts.removed + counts.added > lines.length;
  return (
    <>
      <div className="diff">
        <div className="diff-lines">
          {lines.map((line, i) => (
            <div key={i} className={line.startsWith("+") ? "diff-add" : line.startsWith("-") ? "diff-del" : ""}>
              <span className="diff-sign">{line.startsWith("+") ? "+" : line.startsWith("-") ? "−" : " "}</span>
              {line.slice(1) || " "}
            </div>
          ))}
        </div>
      </div>
      {cut && (
        <p className="diff-note">
          Showing {lines.length} of {counts.removed + counts.added} changed lines.
        </p>
      )}
    </>
  );
}

function Steps({
  turn,
  hunks,
  focus,
}: {
  turn: TurnItem;
  hunks: Map<string, Hunk[]>;
  focus: FileFocus;
}) {
  const [toggled, setToggled] = useState<Record<string, boolean>>({});
  const boundary = untestedAfter(turn.timeline);

  return (
    <ol className="steps">
      {turn.timeline.map((s, i) => {
        const isEdit = s.kind === "edit";
        const key = `${s.step}-${i}`;
        const focused = isEdit && focus.file === s.label;
        const open = isEdit && (toggled[key] ?? (s.after_last_test || focused));
        const counts = isEdit ? editCounts(s) : null;
        const result = isEdit ? null : checkResult(s);
        const cells = (
          <>
            <span className="step-num">{s.step}</span>
            <span className="step-kind">{s.kind}</span>
            <span className="step-label">{isEdit ? <FilePath path={s.label} /> : s.label}</span>
            <span className="step-result">
              {s.after_last_test && <span className="sr-only">Edited after the last passing test. </span>}
              {counts && counts.added + counts.removed > 0 ? (
                <>
                  <span className="count-add">+{counts.added}</span>
                  <span className="count-del">−{counts.removed}</span>
                </>
              ) : counts ? (
                // A file written by a shell command has no recorded lines.
                <span className="step-source">{counts.source === "bash_write" ? "shell write" : counts.source}</span>
              ) : result ? (
                <>
                  {s.detail && <span className="step-detail">{s.detail}</span>}
                  <Status tone={result.tone} label={result.label} />
                </>
              ) : (
                s.detail
              )}
            </span>
            <span className="step-caret" aria-hidden>
              {isEdit && (open ? <ChevronDown size={14} /> : <ChevronRight size={14} />)}
            </span>
          </>
        );
        return (
          <li key={key}>
            {isEdit ? (
              <button
                type="button"
                className={`step${s.after_last_test ? " step-untested" : ""}${focused ? " step-focused" : ""}`}
                aria-expanded={open}
                data-file={s.label}
                onClick={() => setToggled((prev) => ({ ...prev, [key]: !open }))}
              >
                {cells}
              </button>
            ) : (
              <div className="step">{cells}</div>
            )}
            {open && <Diff hunks={hunks.get(stepKey(turn.turn, s.step, s.label))} step={s} />}
            {boundary === s.step && (
              <div className="untested-line" role="separator">
                <span>Not tested after this point</span>
              </div>
            )}
          </li>
        );
      })}
    </ol>
  );
}

function NoteForm({ turn, onAdd }: { turn: number; onAdd: (note: string) => void }) {
  const [open, setOpen] = useState(false);
  const [text, setText] = useState("");
  if (!open) {
    return (
      <button type="button" className="btn-quiet" onClick={() => setOpen(true)}>
        <Plus size={14} aria-hidden />
        Add a note about this turn
      </button>
    );
  }
  return (
    <form
      className="note-form"
      onSubmit={(e) => {
        e.preventDefault();
        if (!text.trim()) return;
        onAdd(`Turn ${turn}: ${text.trim()}`);
        setText("");
        setOpen(false);
      }}
    >
      <input
        type="text"
        aria-label={`Note about turn ${turn}`}
        placeholder="What should the agent do about this turn?"
        value={text}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => e.key === "Escape" && setOpen(false)}
        autoFocus
      />
      <button type="submit" className="btn">
        Add note
      </button>
    </form>
  );
}

export function Turn({
  turn,
  findings,
  hunks,
  open,
  onToggle,
  focus,
  onAddNote,
}: {
  turn: TurnItem;
  findings: Finding[];
  hunks: Map<string, Hunk[]>;
  open: boolean;
  onToggle: () => void;
  focus: FileFocus;
  onAddNote: (note: string) => void;
}) {
  const status = turnStatus(turn);
  const checks = turn.checks_passed + turn.checks_failed;
  const claims = findings.flatMap((f) => (f.claim ? [f.claim] : []));

  return (
    <section className="turn" aria-label={`Turn ${turn.turn}`}>
      <h3>
        <button type="button" className="turn-head" aria-expanded={open} onClick={onToggle}>
          {open ? <ChevronDown size={16} aria-hidden /> : <ChevronRight size={16} aria-hidden />}
          <span className="turn-num">Turn {turn.turn}</span>
          <span className={`turn-prompt${turn.prompt ? "" : " is-empty"}`}>{turn.prompt || "Automated turn"}</span>
          <Status tone={status.tone} label={status.label} />
        </button>
      </h3>

      {open && (
        <div className="turn-body">
          <p className="turn-meta">
            {plural(turn.tool_calls, "tool call")}, {plural(turn.code_files.length, "file")} edited,{" "}
            {checks === 0 ? "no checks run" : `${turn.checks_passed} of ${plural(checks, "check")} passed`}
            {turn.compactions > 0 && (
              <span className="tone-warn">
                . Context was compacted {turn.compactions === 1 ? "once" : `${turn.compactions} times`} in this turn
              </span>
            )}
          </p>

          {turn.summary && (
            <figure className="said">
              <figcaption>Agent's summary</figcaption>
              <blockquote>
                <Summary text={turn.summary} claims={claims} />
              </blockquote>
            </figure>
          )}

          {findings.length > 0 && <FindingList findings={findings} focus={focus} />}

          {turn.timeline.length > 0 ? (
            <>
              <h4>Edits and checks, in order</h4>
              <Steps turn={turn} hunks={hunks} focus={focus} />
            </>
          ) : (
            <p className="empty-line">No file edits or checks were recorded in this turn.</p>
          )}

          <NoteForm turn={turn.turn} onAdd={onAddNote} />
        </div>
      )}
    </section>
  );
}
