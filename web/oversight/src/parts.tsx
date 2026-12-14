import { CircleAlert, CircleCheck, CircleDashed, FileCode2, FileText, FileCog, Lock, TriangleAlert } from "lucide-react";
import type { TimelineStep } from "./types";
import type { Finding, Hunk, Tone } from "./model";
import { editCounts, severityTone, splitPath } from "./model";

export const TONE_ICON = { danger: CircleAlert, warn: TriangleAlert, ok: CircleCheck, lock: Lock, muted: CircleDashed };

export function Status({ tone, label }: { tone: Tone; label: string }) {
  const Icon = TONE_ICON[tone];
  return (
    <span className={`status tone-${tone}`}>
      <Icon size={14} aria-hidden />
      {label}
    </span>
  );
}

export function FileIcon({ path }: { path: string }) {
  const config = /\.(toml|ya?ml|json|ini|env)$/i.test(path);
  const Icon = config ? FileCog : /\.(md|txt)$/i.test(path) ? FileText : FileCode2;
  return <Icon size={16} className={config ? "file-config" : /\.rs$/.test(path) ? "file-rust" : "file-source"} aria-hidden />;
}

export function FilePath({ path }: { path: string }) {
  const { dir, base } = splitPath(path);
  return (
    <span className="path" title={path}>
      {dir && <span className="path-dir">{dir}</span>}
      <span className="path-base">{base}</span>
    </span>
  );
}

/** Each note editor keeps its draft while the user inspects other evidence. */
export interface NoteDraft {
  text: string;
  setText: (value: string) => void;
  add: () => void;
}

export function InlineNote({ draft, label, placeholder, onClose }: {
  draft: NoteDraft;
  label: string;
  placeholder: string;
  onClose: () => void;
}) {
  return (
    <form className="note-form" onSubmit={(e) => {
      e.preventDefault();
      if (!draft.text.trim()) return;
      draft.add();
      onClose();
    }}>
      <input type="text" aria-label={label} placeholder={placeholder} autoFocus
        value={draft.text} onChange={(e) => draft.setText(e.target.value)}
        onKeyDown={(e) => { if (e.key === "Escape" && !e.nativeEvent.isComposing) onClose(); }} />
      <button type="submit" className="btn" disabled={!draft.text.trim()}>Add note</button>
    </form>
  );
}

export interface FileFocus {
  file: string | null;
  show: (path: string) => void;
}

export function FileLink({ path, focus }: { path: string; focus: FileFocus }) {
  return (
    <button
      type="button"
      className="file-link"
      title={`Review edits to ${path}`}
      onClick={() => focus.show(path)}
    >
      <FilePath path={path} />
    </button>
  );
}

/** Ledger text marks code with backticks. */
export function InlineCode({ text }: { text: string }) {
  return <>{text.split("`").map((part, i) => (i % 2 ? <code key={i}>{part}</code> : part))}</>;
}

export function FindingList({ findings, focus }: { findings: Finding[]; focus: FileFocus }) {
  return (
    <ul className="findings">
      {findings.map((f, i) => {
        const tone = severityTone(f.alert);
        const Icon = TONE_ICON[tone];
        return (
          <li key={`${f.alert.code}-${f.alert.step}-${i}`} className="finding">
            <Icon size={16} className={`finding-icon tone-${tone}`} aria-label={`${f.alert.severity} severity`} />
            <div className="finding-body">
              <p className="finding-title">
                <InlineCode text={f.title} />
              </p>
              {(f.claim || f.detail || f.files.length > 0) && (
                <div className="finding-more">
                  {f.claim && <q>{f.claim}</q>}
                  {f.detail &&
                    (f.detailIsCode ? (
                      <code>{f.detail}</code>
                    ) : (
                      <span>
                        <InlineCode text={f.detail} />
                      </span>
                    ))}
                  {f.files.map((file) => (
                    <FileLink key={file} path={file} focus={focus} />
                  ))}
                </div>
              )}
            </div>
            <code className="finding-code" title="Ledger code, as printed by holdback audit">
              {f.alert.code}
            </code>
          </li>
        );
      })}
    </ul>
  );
}

/** Emphasize the changed words only where the edit is an unambiguous one-line replacement. */
function replacement(lines: string[]) {
  if (lines.length !== 2 || !lines[0].startsWith("-") || !lines[1].startsWith("+")) return null;
  const words = lines.map((line) => line.slice(1).split(/([\p{L}\p{N}_]+|\s+)/u));
  const [a, b] = words;
  const length = Math.min(a.length, b.length);
  let start = 0, end = 0;
  while (start < length && a[start] === b[start]) start++;
  while (end < length - start && a[a.length - 1 - end] === b[b.length - 1 - end]) end++;
  if (start + end <= 1) return null;
  return words.map((w) => (
    <>{w.slice(0, start).join("")}<strong>{w.slice(start, w.length - end).join("")}</strong>{w.slice(w.length - end).join("")}</>
  ));
}

/** The lines one recorded edit changed. Long lines scroll inside the block, never the page. */
export function Diff({ hunks, step }: { hunks: Hunk[] | undefined; step: TimelineStep }) {
  const rows = hunks?.flatMap((h) => h.lines.map((line, index) => ({ line, number: h.uncovered.get(index) }))) ?? [];
  const lines = rows.map((r) => r.line);
  if (lines.length === 0) {
    return (
      <p className="diff-note">
        No diff was recorded for this edit. Check the file with git diff.
      </p>
    );
  }
  const counts = editCounts(step);
  const emphasis = hunks?.length === 1 ? replacement(lines) : null;
  const cut = counts !== null && counts.removed + counts.added > lines.length;
  return (
    <>
      <div className="diff" tabIndex={0} role="region" aria-label={`Changed lines in ${step.label}, step ${step.step}`}>
        <div className="diff-lines">
          {rows.map(({ line, number }, i) => {
            const sign = line[0];
            const kind = sign === "+" ? "add" : sign === "-" ? "del" : null;
            return (
              <div key={i} className={kind ? `diff-${kind}` : undefined} data-uncovered={number}>
                <span className="diff-sign">{kind === "add" ? "+" : kind === "del" ? "−" : " "}</span>
                {kind && <span className="sr-only">{kind === "add" ? "Added: " : "Removed: "}</span>}
                <span className="diff-text">{emphasis?.[i] ?? (line.slice(1) || " ")}</span>
                {number && <span className="line-gap" title="No test executed this line"><CircleAlert size={14} />Line {number}<span className="sr-only"> untested</span></span>}
              </div>
            );
          })}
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
