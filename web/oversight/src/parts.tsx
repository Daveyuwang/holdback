import { CircleAlert, CircleCheck, CircleDashed, Lock, TriangleAlert } from "lucide-react";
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

export function FilePath({ path }: { path: string }) {
  const { dir, base } = splitPath(path);
  return (
    <span className="path">
      {dir && <span className="path-dir">{dir}</span>}
      {base}
    </span>
  );
}

export interface FileFocus {
  file: string | null;
  toggle: (path: string) => void;
}

export function FileLink({ path, focus }: { path: string; focus: FileFocus }) {
  const on = focus.file === path;
  return (
    <button
      type="button"
      className="file-link"
      aria-pressed={on}
      title={on ? "Stop highlighting this file" : "Highlight every edit to this file"}
      onClick={() => focus.toggle(path)}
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

/** The lines one recorded edit changed. Long lines scroll inside the block, never the page. */
export function Diff({ hunks, step, id }: { hunks: Hunk[] | undefined; step: TimelineStep; id?: string }) {
  const lines = hunks?.flatMap((h) => h.lines) ?? [];
  if (lines.length === 0) {
    return (
      <p className="diff-note" id={id}>
        No diff was recorded for this edit. Check the file with git diff.
      </p>
    );
  }
  const counts = editCounts(step);
  const cut = counts !== null && counts.removed + counts.added > lines.length;
  return (
    <>
      <div className="diff" id={id} tabIndex={0} role="region" aria-label={`Changed lines in ${step.label}, step ${step.step}`}>
        <div className="diff-lines">
          {lines.map((line, i) => {
            const sign = line[0];
            const kind = sign === "+" ? "add" : sign === "-" ? "del" : null;
            return (
              <div key={i} className={kind ? `diff-${kind}` : undefined}>
                <span className="diff-sign">{kind === "add" ? "+" : kind === "del" ? "−" : " "}</span>
                {kind && <span className="sr-only">{kind === "add" ? "Added: " : "Removed: "}</span>}
                {line.slice(1) || " "}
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
