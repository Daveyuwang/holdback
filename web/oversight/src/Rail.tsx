import { useEffect, useState } from "react";
import { Check, ChevronDown, ChevronRight, Copy, Lock, LockOpen, RotateCw, X } from "lucide-react";
import type { AuditPayload, SemanticUnit } from "./types";
import { plural, unitName, unitStatus } from "./model";
import { FileLink, Status, type FileFocus } from "./parts";

export type CopyState = { kind: "idle" } | { kind: "copied" } | { kind: "blocked" } | { kind: "failed"; message: string };

/** The instructions for the current notes and report, or why they could not be prepared. */
export type Packet = { text: string; error: null } | { text: null; error: string } | null;

/** The steering packet lists at most this many findings. */
const PACKET_FINDINGS = 12;
const FILES_SHOWN = 8;

function SendBack({
  audit,
  blocked,
  notes,
  onAddNote,
  onRemoveNote,
  packet,
  onRetryPacket,
  copyState,
  onCopy,
}: {
  audit: AuditPayload;
  blocked: string | null;
  notes: string[];
  onAddNote: (note: string) => void;
  onRemoveNote: (index: number) => void;
  packet: Packet;
  onRetryPacket: () => void;
  copyState: CopyState;
  onCopy: () => void;
}) {
  const [draft, setDraft] = useState("");
  const [preview, setPreview] = useState(false);
  useEffect(() => {
    if (copyState.kind === "blocked") setPreview(true);
  }, [copyState]);

  const findings = Math.min(audit.alerts.filter((a) => a.severity !== "low").length, PACKET_FINDINGS);
  const parts = [
    findings > 0 && plural(findings, "finding"),
    notes.length > 0 && plural(notes.length, "note"),
    audit.locks.length > 0 && plural(audit.locks.length, "locked group"),
  ].filter(Boolean);
  const empty = parts.length === 0;
  const listed = parts.length > 1 ? `${parts.slice(0, -1).join(", ")} and ${parts[parts.length - 1]}` : parts[0];

  return (
    <section className="rail-block" aria-labelledby="send-heading">
      <h2 id="send-heading">Review notes</h2>
      <p className="hint">
        {blocked
          ? blocked
          : empty
            ? audit.semantic_units.length > 0
              ? "Nothing to send yet. Add a note, or lock a group you have reviewed."
              : "Nothing to send yet. Add a note to send one."
            : `Copy ${listed} as instructions to paste into the agent. Nothing is sent for you.`}
      </p>

      {notes.length > 0 && (
        <ul className="notes">
          {notes.map((note, i) => (
            <li key={`${i}-${note}`}>
              <span>{note}</span>
              <button type="button" className="icon-btn" aria-label={`Remove note: ${note}`} onClick={() => onRemoveNote(i)}>
                <X size={14} aria-hidden />
              </button>
            </li>
          ))}
        </ul>
      )}

      <form
        className="note-form"
        onSubmit={(e) => {
          e.preventDefault();
          if (!draft.trim()) return;
          onAddNote(draft.trim());
          setDraft("");
        }}
      >
        <input
          type="text"
          aria-label="Note for the agent"
          placeholder="Add a note for the agent"
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
        />
        <button type="submit" className="btn" disabled={!draft.trim()}>
          Add
        </button>
      </form>

      <div className="send-actions">
        <button type="button" className="btn btn-primary" disabled={empty || blocked !== null} onClick={onCopy}>
          {copyState.kind === "copied" ? <Check size={15} aria-hidden /> : <Copy size={15} aria-hidden />}
          {copyState.kind === "copied" ? "Copied" : "Copy instructions"}
        </button>
        <button type="button" className="btn-quiet" aria-expanded={preview} onClick={() => setPreview(!preview)}>
          {preview ? <ChevronDown size={14} aria-hidden /> : <ChevronRight size={14} aria-hidden />}
          Preview
        </button>
      </div>
      <div aria-live="polite" className="copy-feedback">
        {copyState.kind === "copied" && <p className="tone-ok">Copied. Paste it into the agent when you are ready.</p>}
        {copyState.kind === "blocked" && <p className="tone-warn">The browser blocked the copy. Select the text below and copy it.</p>}
        {copyState.kind === "failed" && (
          <p className="copy-failed">
            <span className="tone-danger">The instructions could not be prepared: {copyState.message}</span>
            <button type="button" className="btn btn-small" onClick={onCopy} disabled={blocked !== null}>
              <RotateCw size={13} aria-hidden />
              Try again
            </button>
          </p>
        )}
      </div>
      {preview &&
        (packet?.error ? (
          <p className="copy-failed">
            <span className="tone-danger">The preview could not be prepared: {packet.error}</span>
            <button type="button" className="btn btn-small" onClick={onRetryPacket} disabled={blocked !== null}>
              <RotateCw size={13} aria-hidden />
              Try again
            </button>
          </p>
        ) : (
          <pre className="packet" tabIndex={0} aria-label="Instructions preview">
            {packet?.text ?? "Preparing the instructions"}
          </pre>
        ))}
    </section>
  );
}

function Unit({
  unit,
  audit,
  locked,
  lockedIds,
  judged,
  lockBlocked,
  busy,
  onToggleLock,
  focus,
}: {
  unit: SemanticUnit;
  audit: AuditPayload;
  locked: boolean;
  lockedIds: Set<string>;
  judged: boolean;
  lockBlocked: string | null;
  busy: boolean;
  onToggleLock: (unit: SemanticUnit) => void;
  focus: FileFocus;
}) {
  const [all, setAll] = useState(false);
  const { name, scope } = unitName(unit);
  const status = unitStatus(unit, audit.alerts, audit.turns, lockedIds, judged);
  const files = all ? unit.files : unit.files.slice(0, FILES_SHOWN);
  const unmeasured = new Set(audit.coverage?.status === "available" ? (audit.coverage.missing_files ?? []) : []);
  const related = unit.related_units
    .map((id) => audit.semantic_units.find((u) => u.id === id))
    .filter((u) => u !== undefined);

  const fileNote = (file: string) => {
    const cov = audit.coverage?.files[file];
    const churn = audit.high_churn_files[file] ?? 0;
    if (cov && cov.uncovered.length > 0) {
      return <span className="tone-danger">{plural(cov.uncovered.length, "line")} untested</span>;
    }
    if (churn >= 3) return `${churn} edits`;
    if (cov && cov.covered.length > 0) return `${plural(cov.covered.length, "line")} tested`;
    if (unmeasured.has(file)) return <span title="The coverage report has no data for this file">Not measured</span>;
    return null;
  };

  return (
    <li className="unit">
      <div className="unit-head">
        <div className="unit-title">
          <span className="unit-name">{name}</span>
          {scope && <span className="unit-scope">{scope}</span>}
        </div>
        <button
          type="button"
          className="btn btn-small"
          disabled={busy || lockBlocked !== null}
          title={lockBlocked ?? (locked ? "Stop watching this group for changes" : "Mark as reviewed and flag any later change")}
          onClick={() => onToggleLock(unit)}
        >
          {locked ? <LockOpen size={13} aria-hidden /> : <Lock size={13} aria-hidden />}
          {locked ? "Unlock" : "Lock"}
        </button>
      </div>
      <span className="unit-status">
        <Status tone={status.tone} label={status.label} />
        {locked && status.tone !== "lock" && <Status tone="lock" label="Locked" />}
      </span>
      <ul className="unit-files">
        {files.map((file) => (
          <li key={file}>
            <FileLink path={file} focus={focus} />
            <span className="file-note">{fileNote(file)}</span>
          </li>
        ))}
      </ul>
      {unit.files.length > FILES_SHOWN && !all && (
        <button type="button" className="btn-quiet" onClick={() => setAll(true)}>
          Show all {unit.files.length} files
        </button>
      )}
      {unit.symbols.length > 0 && (
        <p className="unit-extra">
          Touches <code>{unit.symbols.slice(0, 5).join(", ")}</code>
          {unit.symbols.length > 5 && ` and ${unit.symbols.length - 5} more`}
        </p>
      )}
      {related.length > 0 && <p className="unit-extra">Shares a module with {related.map((u) => u.title).join(", ")}</p>}
    </li>
  );
}

export function Rail({
  audit,
  judged,
  blocked,
  lockedIds,
  busy,
  onToggleLock,
  focus,
  notes,
  onAddNote,
  onRemoveNote,
  packet,
  onRetryPacket,
  copyState,
  onCopy,
}: {
  audit: AuditPayload;
  judged: boolean;
  /** Why actions that need the current report are off, such as a failed refresh. */
  blocked: string | null;
  lockedIds: Set<string>;
  busy: boolean;
  onToggleLock: (unit: SemanticUnit) => void;
  focus: FileFocus;
  notes: string[];
  onAddNote: (note: string) => void;
  onRemoveNote: (index: number) => void;
  packet: Packet;
  onRetryPacket: () => void;
  copyState: CopyState;
  onCopy: () => void;
}) {
  const masked = audit.metrics.outbound_masked_sightings;
  return (
    <aside className="rail" aria-label="Review notes and locks">
      <SendBack
        audit={audit}
        blocked={blocked}
        notes={notes}
        onAddNote={onAddNote}
        onRemoveNote={onRemoveNote}
        packet={packet}
        onRetryPacket={onRetryPacket}
        copyState={copyState}
        onCopy={onCopy}
      />

      {audit.semantic_units.length > 0 && (
        <section className="rail-block" aria-labelledby="files-heading">
          <h2 id="files-heading">Changed files</h2>
          {audit.locks.length === 0 && (
            <p className="hint">Lock a group once you have reviewed it. holdback then flags any later change to it.</p>
          )}
          <ul className="units">
            {audit.semantic_units.map((unit) => (
              <Unit
                key={unit.id}
                unit={unit}
                audit={audit}
                locked={lockedIds.has(unit.id)}
                lockedIds={lockedIds}
                judged={judged}
                lockBlocked={blocked}
                busy={busy}
                onToggleLock={onToggleLock}
                focus={focus}
              />
            ))}
          </ul>
        </section>
      )}

      {masked > 0 && (
        <p className="rail-foot">The privacy layer has logged {plural(masked, "replaced value")} on this machine.</p>
      )}
    </aside>
  );
}
