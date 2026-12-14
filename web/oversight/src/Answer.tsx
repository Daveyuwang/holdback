import { useId, useState, type ReactNode } from "react";
import {
  CircleAlert,
  CircleCheck,
  CircleDashed,
  CircleSlash,
  CircleX,
  ArrowUpRight,
  ArrowDown,
  ChevronDown,
  ChevronsDownUp,
  ChevronsUpDown,
  FilePen,
  Lock,
  LockOpen,
  MessageSquarePlus,
  TriangleAlert,
} from "lucide-react";
import type { Evidence, SemanticUnit, TimelineStep, TurnItem } from "./types";
import type { ChainNode, Group, Hunk, Lead, NodeKind, Tone } from "./model";
import { IssueIcon, IssuePicker, WrapButton } from "./Workspace";
import { basename, editCounts, plural, queueLabel, stepKey } from "./model";
import { Diff, FilePath, FindingList, InlineCode, InlineNote, type FileFocus, type NoteDraft } from "./parts";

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
  draftFor: (file: string) => NoteDraft;
}

function ChangeBlock({
  turn,
  step,
  hunks,
  actions,
  open,
  onToggle,
  onShowFile,
  configLink,
}: {
  turn: number;
  step: TimelineStep;
  hunks: Map<string, Hunk[]>;
  actions: ReviewActions;
  open: boolean;
  onToggle: () => void;
  onShowFile: () => void;
  configLink?: ReactNode;
}) {
  const [noting, setNoting] = useState(false);
  const draft = actions.draftFor(step.label);
  const counts = editCounts(step);
  const unit = actions.unitOf(step.label);
  const locked = unit !== undefined && actions.lockedIds.has(unit.id);
  const head = useId();

  return (
    <article className="change" tabIndex={-1} data-change={stepKey(turn, step.step, step.label)} aria-labelledby={head}>
      <header className="change-head">
        <h3 id={head}>
          <button type="button" className="icon-btn change-toggle" aria-expanded={open} aria-controls={`${head}-body`} aria-label={`Toggle diff for ${step.label}`} onClick={onToggle}>
            <ChevronDown size={17} aria-hidden />
          </button>
          <button className="file-link" title="View file history" onClick={onShowFile}>
            <FilePath path={step.label} />
          </button>
        </h3>
        {counts && counts.added + counts.removed > 0 && (
          <span className="change-count">
            <span className="count-add">+{counts.added}</span> <span className="count-del">−{counts.removed}</span>
          </span>
        )}
        {configLink ?? <span className="change-where">Step {step.step}</span>}
        <span className="change-actions">
          <button
            type="button"
            className={`icon-btn${draft.text ? " has-draft" : ""}`}
            data-tip={noting ? undefined : draft.text ? "Continue note" : "Add note"}
            aria-label={`Note about ${step.label}`}
            aria-expanded={noting}
            onClick={() => setNoting(!noting)}
          >
            <MessageSquarePlus size={16} aria-hidden />
          </button>
          {unit && (
            <button
              type="button"
              className={`icon-btn${locked ? " tone-lock" : ""}`}
              aria-label={locked ? "Unlock group" : "Lock group"}
              aria-pressed={locked}
              data-tip={actions.lockBlocked ?? `${locked ? "Unlock" : "Lock"} group · ${plural(unit.files.length, "file")}`}
              disabled={actions.busy || actions.lockBlocked !== null}
              aria-description={actions.lockBlocked ?? `${unit.title} · ${plural(unit.files.length, "file")}`}
              onClick={() => actions.onToggleLock(unit)}
            >
              {locked ? <Lock size={16} aria-hidden /> : <LockOpen size={16} aria-hidden />}
            </button>
          )}
        </span>
      </header>
      {noting && (
        <InlineNote draft={draft} label={`Note about ${step.label}`}
          placeholder={`What should the agent change in ${basename(step.label)}?`} onClose={() => setNoting(false)} />
      )}
      <div className="change-body" id={`${head}-body`} inert={!open} aria-hidden={!open}>
        <div><Diff hunks={hunks.get(stepKey(turn, step.step, step.label))} step={step} /></div>
      </div>
    </article>
  );
}

function Chain({ nodes, onCheck, onEdit, onGap }: {
  nodes: ChainNode[];
  onCheck: (turn: number, step: number) => void;
  onEdit: (step: TimelineStep) => void;
  onGap: (file: string) => void;
}) {
  return (
    <ol className="chain" aria-label="Events in order">
      {nodes.map((n, i) => {
        const Icon = NODE_ICON[n.kind];
        const { check, uncoveredFile } = n;
        const visit = check ? () => onCheck(check.turn, check.step) : uncoveredFile ? () => onGap(uncoveredFile) : null;
        return (
          <li key={i} className="chain-node">
            <span className={`chain-icon tone-${n.tone}`}><Icon size={16} aria-hidden /></span>
            <div className="chain-text">
              {n.edits ? (
                <span className="chain-label">
                  {n.label}{" "}
                  {n.edits.map((step, j) => (
                    <button className="evidence-link" key={j} onClick={() => onEdit(step)}
                      title={`Show changes to ${step.label} at step ${step.step}`}>
                      {basename(step.label)}<ArrowUpRight size={13} />
                    </button>
                  ))}
                </span>
              ) : visit ? (
                <button className="evidence-link" onClick={visit}>{n.label}<ArrowUpRight size={13} /></button>
              ) : <span className="chain-label">{n.label}</span>}
              {n.command && <code>{n.command}</code>}
              {n.detail && <span className="chain-detail">{n.detail}</span>}
            </div>
            {n.steps && <span className="chain-step">{n.steps}</span>}
          </li>
        );
      })}
    </ol>
  );
}

export function LeadView({
  lead,
  saved,
  agent,
  hunks,
  focus,
  actions,
  groups,
  onShowTurn,
  onSelect,
  wrap,
  onWrap,
}: {
  lead: Lead;
  saved?: { folded: string[]; details: boolean };
  agent: string;
  hunks: Map<string, Hunk[]>;
  focus: FileFocus;
  actions: ReviewActions;
  groups: Group[];
  onShowTurn: (turn: number, step?: number) => void;
  onSelect: (group: Group) => void;
  wrap: boolean;
  onWrap: () => void;
}) {
  const { group, turn, changes } = lead;
  const quote = lead.claim ?? turn?.summary;
  const [collapsed, setCollapsed] = useState(() => new Set(saved?.folded));
  const keys = changes.map((c) => stepKey(c.turn, c.step.step, c.step.label));
  const allClosed = keys.every((key) => collapsed.has(key));
  const reveal = (index: number, gap = false) => {
    const key = keys[index];
    const el = Array.from(document.querySelectorAll<HTMLElement>(".change")).find((node) => node.dataset.change === key);
    if (!el) return;
    setCollapsed((prev) => {
      const next = new Set(prev);
      next.delete(key);
      return next;
    });
    requestAnimationFrame(() => {
      if (!el.isConnected) return;
      const target = (gap && el.querySelector<HTMLElement>("[data-uncovered]")) || el;
      const calm = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
      target.scrollIntoView({ behavior: calm ? "auto" : "smooth", block: "center" });
      el.focus({ preventScroll: true });
      target.classList.remove("reached");
      void target.offsetWidth;
      target.classList.add("reached");
    });
  };
  const showGap = (file: string) => {
    const index = changes.findIndex((c, i) => c.step.label === file && hunks.get(keys[i])?.some((h) => h.uncovered.size));
    if (index < 0) focus.show(file);
    else reveal(index, true);
  };
  const hasEvidence = quote || lead.chain.length > 0 || turn;

  return (
    <>
      <div className="lead-meta">
        <span className="issue-type"><IssueIcon group={group} />{queueLabel(group)}</span>
        <IssuePicker groups={groups} active={group} onSelect={onSelect} />
      </div>
      <header className="lead-head">
        <h1><InlineCode text={lead.action} /></h1>
        <p className="subtitle"><InlineCode text={lead.reason} /></p>
        {changes.length > 0 && (
          <button className="btn-link jump-code" onClick={() => {
            const gap = lead.chain.find((node) => node.uncoveredFile);
            const index = changes.findIndex((c) => c.step.label === gap?.uncoveredFile);
            reveal(Math.max(index, 0), index >= 0);
          }}>Jump to code <ArrowDown size={15} /></button>
        )}
      </header>
      <div className={`review-grid${hasEvidence ? "" : " solo"}`}>
        {hasEvidence && (
          <section className="proof" aria-label="Evidence">
            <header className="section-head">
              <h2>Evidence</h2>
              {turn && (
                <button className="btn-link" title="View turn in timeline" onClick={() => onShowTurn(turn.turn)}>
                  Turn {turn.turn} <ArrowUpRight size={15} />
                </button>
              )}
            </header>
            <div className="evidence-panel">
              {quote && (
                <figure className="claim">
                  <figcaption>{agent}’s {lead.claim ? "claim" : "summary"}</figcaption>
                  <blockquote><q>{quote}</q></blockquote>
                </figure>
              )}
              {lead.chain.length > 0 && <Chain nodes={lead.chain} onCheck={onShowTurn} onGap={showGap}
                onEdit={(step) => {
                  const index = changes.findIndex((c) => c.step === step);
                  if (index < 0) onShowTurn(group.turn, step.step);
                  else reveal(index);
                }} />}
              {!quote && lead.chain.length === 0 && turn && <p className="empty-line">{turn.prompt || "No summary recorded."}</p>}
            </div>
          </section>
        )}
        <div className="change-stack">
          {changes.length > 0 && (
            <section aria-label="Related changes">
              <header className="section-head">
                <h2>Changes</h2>
                <div className="view-tools">
                  <WrapButton wrap={wrap} onWrap={onWrap} />
                  {changes.length > 1 && (
                    <button className="btn-quiet" aria-label={allClosed ? "Expand all" : "Collapse all"}
                      title={allClosed ? "Expand all" : "Collapse all"}
                      onClick={() => setCollapsed(new Set(allClosed ? [] : keys))}>
                      {allClosed ? <ChevronsUpDown size={15} /> : <ChevronsDownUp size={15} />}
                      <span>{allClosed ? "Expand all" : "Collapse all"}</span>
                    </button>
                  )}
                </div>
              </header>
              {changes.map((c, i) => {
                const config = groups.find((g) => g !== group && g.turn === c.turn &&
                  g.findings[0].alert.code === "A5_SILENT_BOUNDARY_EDIT" && g.files.includes(c.step.label));
                return (
                  <ChangeBlock key={keys[i]} turn={c.turn} step={c.step} hunks={hunks} actions={actions}
                    configLink={config && (
                      <button className="btn-link config-link" title={`Step ${c.step.step}`} onClick={() => onSelect(config)}>
                        Review config <ArrowUpRight size={14} />
                      </button>
                    )}
                    open={!collapsed.has(keys[i])} onShowFile={() => focus.show(c.step.label)}
                    onToggle={() => {
                      const next = new Set(collapsed);
                      if (!next.delete(keys[i])) next.add(keys[i]);
                      setCollapsed(next);
                    }} />
                );
              })}
            </section>
          )}
          <details className="finding-details" open={saved?.details ?? (changes.length === 0)}>
            <summary><ChevronDown size={16} />{plural(group.findings.length, "finding")}</summary>
            <FindingList findings={group.findings} focus={focus} />
          </details>
        </div>
      </div>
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
  onShowTurn: (turn: number, step?: number) => void;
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
