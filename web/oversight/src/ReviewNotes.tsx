import { useEffect, useMemo, useState } from "react";
import { Check, Copy, Eye, MessageSquareText, Plus, X } from "lucide-react";
import type { NoteDraft } from "./parts";
import type { AuditPayload } from "./types";
import { instructions, noteText, plural, type Group, type Note } from "./model";
import { Dialog } from "./Workspace";

export function ReviewNotes({
  audit, mode, onMode, blocked, notes, draft, onRemoveNote, groups, issue,
}: {
  audit: AuditPayload;
  mode: "notes" | "preview" | null;
  onMode: (mode: "notes" | "preview" | null) => void;
  blocked: string | null;
  notes: Note[];
  draft: NoteDraft;
  onRemoveNote: (index: number) => void;
  groups: Group[];
  issue?: Group;
}) {
  const [all, setAll] = useState(false);
  const [feedback, setFeedback] = useState<{text: string; copied: boolean} | null>(null);
  const selected = mode && all ? undefined : issue;
  const text = useMemo(() => blocked ? "" : instructions(audit, groups, notes, selected),
    [audit, groups, notes, selected, blocked]);
  const copied = feedback?.text === text && feedback.copied;
  const label = selected ? "Copy fix request" : "Copy all instructions";
  useEffect(() => {
    if (!feedback?.copied) return;
    const timer = window.setTimeout(() => setFeedback(null), 2200);
    return () => window.clearTimeout(timer);
  }, [feedback]);
  const onCopy = async () => {
    if (!text) return;
    try {
      await navigator.clipboard.writeText(text);
      setFeedback({ text, copied: true });
    } catch {
      setFeedback({ text, copied: false });
      onMode("preview");
    }
  };
  const copy = (
    <button className="btn primary" disabled={!text} onClick={onCopy}
      aria-label={copied ? "Copied" : label} title={blocked ?? label}>
      {copied ? <Check className="copy-check" size={17} /> : <Copy size={16} />}
      <span>{copied ? "Copied" : label}</span>
    </button>
  );
  return (
    <>
      <button className="notes-button" aria-label="Review notes" title="Review notes (N)" onClick={() => onMode("notes")}>
        <MessageSquareText size={17} /><span>Notes</span>
        {notes.length > 0 && <span className="count">{notes.length}</span>}
      </button>
      <div className="copy-action">
        {copy}
        <button title="Preview instructions" aria-label="Preview instructions" onClick={() => onMode("preview")}><Eye size={16} /></button>
      </div>
      <span className="sr-only" role="status">{copied ? "Instructions copied" : ""}</span>
      {mode && (
        <Dialog title="Instructions for the agent" className="notes-panel" onClose={() => { setAll(false); onMode(null); }}>
          <div className="switcher">
            <button aria-pressed={mode === "notes"} onClick={() => onMode("notes")}>Notes ({notes.length})</button>
            <button aria-pressed={mode === "preview"} onClick={() => onMode("preview")}>Preview</button>
          </div>
          {mode === "notes" ? (
            <>
              <form className="composer" onSubmit={(e) => {
                e.preventDefault();
                draft.add();
              }}>
                <textarea aria-label="Note for the agent" placeholder="What should the agent change?" rows={4}
                  value={draft.text} onChange={(e) => draft.setText(e.target.value)}
                  onKeyDown={(e) => { if ((e.metaKey || e.ctrlKey) && e.key === "Enter" && !e.nativeEvent.isComposing) e.currentTarget.form?.requestSubmit(); }} />
                <button className="btn" type="submit" disabled={!draft.text.trim()}><Plus size={16} />Add note</button>
              </form>
              <ul className="notes">
                {notes.map((note, i) => (
                  <li key={i}>
                    <span>{noteText(note)}</span>
                    <button className="icon-btn" aria-label={`Remove note ${i + 1}`} onClick={() => onRemoveNote(i)}><X size={15} /></button>
                  </li>
                ))}
              </ul>
            </>
          ) : (
            <>
              {issue && (
                <div className="scope" role="group" aria-label="Instructions to copy">
                  <button aria-pressed={!all} onClick={() => setAll(false)}>This issue</button>
                  <button aria-pressed={all} onClick={() => setAll(true)}>Entire session</button>
                </div>
              )}
              {text && <pre className="packet" key={text} tabIndex={0} aria-label="Instructions preview">{text}</pre>}
            </>
          )}
          <footer>
            <div role="status">
              {feedback?.text === text && !feedback.copied &&
                <p className="tone-warn">Clipboard access denied. Select and copy the preview.</p>}
            </div>
            {blocked || !text ? <p>{blocked ?? "Add a note to prepare instructions."}</p> : (
              <p>{selected ? "Current issue and relevant notes" : `Entire session · ${plural(groups.length, "issue")}`}
                {audit.locks.length > 0 && ` · ${plural(audit.locks.length, "locked group")}`}</p>
            )}
            {copy}
            <p className="hint">Nothing is sent automatically.</p>
          </footer>
        </Dialog>
      )}
    </>
  );
}
