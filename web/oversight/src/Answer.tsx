import { useState, type ReactNode } from "react";
import {
  CircleAlert,
  CircleCheck,
  CircleDashed,
  CircleSlash,
  CircleX,
  FileDiff,
  FilePen,
  Lock,
  LockOpen,
  MessageSquarePlus,
  TriangleAlert,
} from "lucide-react";
import type { Evidence, SemanticUnit, TimelineStep, TurnItem } from "./types";
import type { ChainNode, Group, Hunk, Lead, NodeKind, Tone } from "./model";
import { basename, editCounts, stepKey } from "./model";
import { Diff, FilePath, FindingList, InlineCode, Status, type FileFocus } from "./parts";

const HEAD_ICON = { danger: CircleAlert, warn: TriangleAlert, ok: CircleCheck, lock: Lock, muted: CircleDashed };
const NODE_ICON: Record<NodeKind, typeof CircleCheck> = {
  pass: CircleCheck,
  fail: CircleX,
  edit: FilePen,
  subset: TriangleAlert,
  missing: CircleSlash,
};

export function Heading({ tone, title, children }: { tone: Tone; title: string; children?: ReactNode }) {
  const Icon = HEAD_ICON[tone];
  return (
    <header className="answer-head">
      <Icon size={24} className={`answer-icon tone-${tone}`} aria-hidden />
      <div>
        <h1 id="answer-heading" tabIndex={-1}>
          <InlineCode text={title} />
        </h1>
        {children && <p className="answer-reason">{children}</p>}
      </div>
    </header>
  );
}

/** What holdback could not read, and what to do instead of trusting the review. */
export function EvidenceProblem({ evidence }: { evidence: Evidence }) {
  return (
    <dl className="evidence">
      <div>
        <dt>Not read</dt>
        <dd>
          <ul className="issues">
            {evidence.issues.map((issue, i) => (
              <li key={`${issue.code}-${i}`}>
                <code>{issue.code}</code> {issue.detail}
              </li>
            ))}
          </ul>
        </dd>
      </div>
      {evidence.recovery && (
        <div>
          <dt>Do instead</dt>
          <dd className="recovery">
            <InlineCode text={evidence.recovery} />
          </dd>
        </div>
      )}
    </dl>
  );
}

/** The file-level review actions GitHub puts on a diff's header: a note and the lock of the file's group. */
export interface ReviewActions {
  /** Why locking is off right now, such as a failed refresh. */
  lockBlocked: string | null;
  busy: boolean;
  unitOf: (file: string) => SemanticUnit | undefined;
  lockedIds: Set<string>;
  onToggleLock: (unit: SemanticUnit) => void;
  onAddNote: (note: string) => void;
}

function ChangeBlock({
  turn,
  step,
  hunks,
  actions,
}: {
  turn: number;
  step: TimelineStep;
  hunks: Map<string, Hunk[]>;
  actions: ReviewActions;
}) {
  const [noting, setNoting] = useState(false);
  const [text, setText] = useState("");
  const [added, setAdded] = useState(false);
  const counts = editCounts(step);
  const unit = actions.unitOf(step.label);
  const locked = unit !== undefined && actions.lockedIds.has(unit.id);
  const head = `change-${turn}-${step.step}-${step.label}`;

  return (
    <article className="change" aria-labelledby={head}>
      <header className="change-head">
        <h3 id={head}>
          <FilePath path={step.label} />
        </h3>
        <span className="change-where">
          Turn {turn}, step {step.step}
          {counts && counts.added + counts.removed > 0 && (
            <>
              {" "}
              <span className="count-add">+{counts.added}</span> <span className="count-del">−{counts.removed}</span>
            </>
          )}
        </span>
        <span className="change-actions">
          {locked && <Status tone="lock" label="Locked" />}
          <button
            type="button"
            className="btn btn-small"
            aria-expanded={noting}
            onClick={() => {
              setNoting(!noting);
              setAdded(false);
            }}
          >
            <MessageSquarePlus size={14} aria-hidden />
            Note
          </button>
          {unit && (
            <button
              type="button"
              className="btn btn-small"
              disabled={actions.busy || actions.lockBlocked !== null}
              title={
                actions.lockBlocked ??
                (locked ? `Stop watching ${unit.title} for changes` : `Mark ${unit.title} as reviewed and flag any later change`)
              }
              onClick={() => actions.onToggleLock(unit)}
            >
              {locked ? <LockOpen size={14} aria-hidden /> : <Lock size={14} aria-hidden />}
              {locked ? "Unlock group" : "Lock group"}
            </button>
          )}
        </span>
      </header>
      {noting && (
        <form
          className="note-form change-note"
          onSubmit={(e) => {
            e.preventDefault();
            if (!text.trim()) return;
            actions.onAddNote(`${step.label}: ${text.trim()}`);
            setText("");
            setNoting(false);
            setAdded(true);
          }}
        >
          <input
            type="text"
            aria-label={`Note about ${step.label}`}
            placeholder={`What should the agent change in ${basename(step.label)}?`}
            value={text}
            onChange={(e) => setText(e.target.value)}
            onKeyDown={(e) => e.key === "Escape" && setNoting(false)}
            autoFocus
          />
          <button type="submit" className="btn" disabled={!text.trim()}>
            Add note
          </button>
        </form>
      )}
      {added && (
        <p className="note-added" role="status">
          Note added to the review notes.
        </p>
      )}
      <Diff hunks={hunks.get(stepKey(turn, step.step, step.label))} step={step} />
    </article>
  );
}

function Chain({ nodes }: { nodes: ChainNode[] }) {
  return (
    <ol className="chain" aria-label="Events in order">
      {nodes.map((n, i) => {
        const Icon = NODE_ICON[n.kind];
        return (
          <li key={i} className={`chain-node${n.tone === "danger" ? " is-open" : ""}`}>
            <Icon size={16} className={`chain-icon tone-${n.tone}`} aria-hidden />
            <span className="chain-label">{n.label}</span>
            {(n.command || n.where) && (
              <span className="chain-detail">
                {n.command && <code>{n.command}</code>}
                {n.command && n.where && " · "}
                {n.where}
              </span>
            )}
          </li>
        );
      })}
    </ol>
  );
}

export function LeadView({
  lead,
  hunks,
  focus,
  actions,
  others,
  onShowTurn,
  onShowOthers,
}: {
  lead: Lead;
  hunks: Map<string, Hunk[]>;
  focus: FileFocus;
  actions: ReviewActions;
  others: number;
  onShowTurn: (turn: number) => void;
  onShowOthers: () => void;
}) {
  const turn = lead.turn;
  const quote = lead.claim ?? turn?.summary ?? null;
  const files = [...new Set(lead.changes.map((c) => c.step.label))];

  const showChanges = () => {
    const el = document.getElementById("lead-changes");
    if (!el) return;
    const calm = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    el.scrollIntoView({ block: "start", behavior: calm ? "auto" : "smooth" });
    el.focus({ preventScroll: true });
  };

  return (
    <>
      <dl className="evidence">
        {quote && (
          <div>
            <dt>{lead.claim ? "Agent claim" : "Agent's summary"}</dt>
            <dd className="claim">
              <q>{quote}</q>
              {turn && (
                <button type="button" className="btn-link" onClick={() => onShowTurn(turn.turn)}>
                  Turn {turn.turn}
                </button>
              )}
            </dd>
          </div>
        )}
        {lead.chain.length > 0 && (
          <div>
            <dt>Evidence</dt>
            <dd>
              <Chain nodes={lead.chain} />
            </dd>
          </div>
        )}
      </dl>

      {(lead.changes.length > 0 || others > 0) && (
        <div className="answer-actions">
          {lead.changes.length > 0 && (
            <button type="button" className="btn" onClick={showChanges}>
              <FileDiff size={15} aria-hidden />
              Show changed lines
            </button>
          )}
          {others > 0 && (
            <button type="button" className="btn btn-plain" onClick={onShowOthers}>
              Other findings ({others})
            </button>
          )}
        </div>
      )}

      {lead.changes.length > 0 && (
        <section className="changes" id="lead-changes" tabIndex={-1} aria-labelledby="changes-heading">
          <h2 id="changes-heading" className="section-heading">
            {files.length === 1 ? `Changed lines in ${basename(files[0])}` : "Changed lines"}
          </h2>
          {lead.changes.map((c) => (
            <ChangeBlock key={`${c.turn}-${c.step.step}-${c.step.label}`} turn={c.turn} step={c.step} hunks={hunks} actions={actions} />
          ))}
        </section>
      )}

      <section aria-labelledby="group-heading">
        <h2 id="group-heading" className="section-heading">
          {lead.group.findings.length === 1 ? "Finding" : "Findings on these changes"}
        </h2>
        <FindingList findings={lead.group.findings} focus={focus} />
      </section>
    </>
  );
}

/** Findings outside the lead, by turn, each with a way to its turn. */
export function GroupList({
  id,
  title,
  groups,
  turns,
  focus,
  onShowTurn,
}: {
  id: string;
  title: string;
  groups: Group[];
  turns: TurnItem[];
  focus: FileFocus;
  onShowTurn: (turn: number) => void;
}) {
  return (
    <section id={id} tabIndex={-1} aria-labelledby={`${id}-heading`}>
      <h2 id={`${id}-heading`} className="section-heading">
        {title}
      </h2>
      <ul className="groups">
        {groups.map((g) => {
          const turn = turns.find((t) => t.turn === g.turn);
          return (
            <li key={g.id} className="group">
              <div className="group-head">
                <span className="group-where">
                  {turn ? (
                    <>
                      Turn {turn.turn}
                      {turn.prompt && <span className="group-prompt">{turn.prompt}</span>}
                    </>
                  ) : (
                    "Across the session"
                  )}
                </span>
                {turn && (
                  <button type="button" className="btn-link" onClick={() => onShowTurn(turn.turn)}>
                    Show turn {turn.turn}
                  </button>
                )}
              </div>
              <FindingList findings={g.findings} focus={focus} />
            </li>
          );
        })}
      </ul>
    </section>
  );
}
