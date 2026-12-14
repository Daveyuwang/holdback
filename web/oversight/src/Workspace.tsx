import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import {
  ArrowRight, Check, ChevronDown, ChevronRight, CircleAlert, CircleX,
  Lock, Search, WrapText, X,
} from "lucide-react";
import type { AuditPayload, SessionItem } from "./types";
import { basename, harnessName, plural, queueLabel, requestFiles, sessionTime, unitName, unitStatus, type Group, type Panel } from "./model";
import { FileIcon, FilePath, Status } from "./parts";

/** Original lowercase wordmark, drawn on a 30-unit baseline. */
export function Wordmark({ version }: { version?: string }) {
  return (
    <svg className="wordmark" viewBox="0 0 184 34" role="img" aria-label="holdback" fill="currentColor" fillRule="evenodd">
      <title>{version ? `holdback ${version}` : "holdback"}</title>
      <g transform="translate(5 1) skewX(-7)">
        <path d="M1 1 7.7 0v11.4C9.2 9.2 11.5 8 14.4 8 19.2 8 22 11 22 16.3V30h-6.7V17.5c0-2.6-1.1-3.9-3.4-3.9-2.6 0-4.2 1.9-4.2 5V30H1Z" />
        <path d="M35 8c6.9 0 11.5 4.5 11.5 11.3S41.9 30.6 35 30.6 23.5 26.1 23.5 19.3 28.1 8 35 8Zm0 5.3c-3 0-4.7 2.2-4.7 6s1.7 6 4.7 6 4.7-2.2 4.7-6-1.7-6-4.7-6Z" />
        <path d="M48.4 1 55 0v30h-6.6Z" />
        <path d="M73 1 79.7 0v30h-6.5v-2.8c-1.4 2.2-3.7 3.4-6.9 3.4-5.6 0-9.5-4.4-9.5-11.3S60.7 8 66.4 8c3 0 5.1 1.1 6.6 3.1Zm-4.7 12.4c-3 0-4.7 2.2-4.7 5.9s1.7 5.9 4.7 5.9 4.9-2.3 4.9-5.9-1.9-5.9-4.9-5.9Z" />
        <path d="M82.6 1 89.2 0v11.1C90.7 9.1 93 8 96 8c5.6 0 9.4 4.4 9.4 11.3S101.6 30.6 96 30.6c-3.2 0-5.6-1.2-7-3.4V30h-6.4Zm11.3 12.4c-3 0-4.9 2.3-4.9 5.9s1.9 5.9 4.9 5.9 4.7-2.2 4.7-5.9-1.7-5.9-4.7-5.9Z" />
        <path d="M122.3 8.6h6.5V30h-6.5v-2.8c-1.4 2.2-3.6 3.4-6.8 3.4-5.4 0-9.3-4.4-9.3-11.3S110.1 8 115.6 8c3 0 5.3 1.2 6.7 3.4Zm-4.7 4.8c-2.9 0-4.7 2.2-4.7 5.9s1.8 5.9 4.7 5.9 4.9-2.3 4.9-5.9-2-5.9-4.9-5.9Z" />
        <path d="M152.3 16.4 146 17.5c-.5-2.7-1.9-4.1-4.2-4.1-2.8 0-4.5 2.2-4.5 5.9s1.7 5.9 4.5 5.9c2.3 0 3.8-1.5 4.3-4.2l6.3 1.1c-.9 5.3-4.8 8.5-10.7 8.5-6.8 0-11.2-4.5-11.2-11.3S134.9 8 141.7 8c5.9 0 9.9 3.3 10.6 8.4Z" />
        <path d="M154.2 1 161 0v17.5l7.1-8.9h8.1l-8.2 9.5 8.8 11.9h-8.2l-5.2-7.6-2.4 2.7V30h-6.8Z" />
      </g>
    </svg>
  );
}

export function Dialog({ title, onClose, children, className = "" }: {
  title: string;
  onClose: () => void;
  children: ReactNode;
  className?: string;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const node = dialog.current!;
    node.showModal();
    node.querySelector<HTMLElement>('input[type=search], .choice-list [aria-current="true"], textarea')?.focus();
    return () => node.close();
  }, []);
  return (
    <dialog className={className} aria-label={title} ref={dialog}
      onCancel={onClose} onClick={(event) => { if (event.target === event.currentTarget) onClose(); }}>
      <div className="dialog-content">
        <header className="dialog-head">
          <h2>{title}</h2>
          <button className="icon-btn" aria-label="Close" onClick={onClose}><X size={18} /></button>
        </header>
        {children}
      </div>
    </dialog>
  );
}

export function WrapButton({ wrap, onWrap }: { wrap: boolean; onWrap: () => void }) {
  return (
    <button className="btn-quiet" aria-pressed={wrap} aria-label="Wrap lines" title="Wrap long lines" onClick={onWrap}>
      <WrapText size={16} /><span>Wrap</span>
    </button>
  );
}

function Filter({ value, onChange, label, onEnter }: {
  value: string;
  onChange: (text: string) => void;
  label: string;
  onEnter: () => void;
}) {
  return (
    <label className="filter">
      <Search size={16} />
      <input type="search" value={value} placeholder={label} aria-label={label} onChange={(e) => onChange(e.target.value)}
        onKeyDown={(e) => { if (e.key === "Enter" && !e.nativeEvent.isComposing) onEnter(); }} />
    </label>
  );
}

export function SessionPicker({ repo, sessions, session, onChange }: {
  repo: string;
  sessions: SessionItem[];
  session: string;
  onChange: (path: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const [filter, setFilter] = useState("");
  const current = sessions.find((s) => s.path === session);
  const matches = sessions.filter((s) =>
    [harnessName(s.harness), s.label, s.title].join(" ").toLowerCase().includes(filter.trim().toLowerCase())
  );
  const choose = (item: SessionItem) => {
    setOpen(false);
    if (session !== item.path) onChange(item.path);
  };
  return (
    <div className="session-path">
      <span className="slash" aria-hidden>/</span>
      {sessions.length > 0 ? (
        <button className="session-pick" aria-haspopup="dialog" aria-label="Switch session"
          title={[repo, current && harnessName(current.harness), current?.title || current?.label].filter(Boolean).join(" · ")}
          onClick={() => { setFilter(""); setOpen(true); }}>
          <span className="repo">{basename(repo)}</span>
          {current && sessions.length > 1 && <span className="session-name">{current.title || current.label}</span>}
          <ChevronDown size={15} />
        </button>
      ) : <span className="repo" title={repo}>{basename(repo)}</span>}
      {open && (
        <Dialog title={`Sessions in ${basename(repo)}`} onClose={() => setOpen(false)}>
          <Filter value={filter} onChange={setFilter} label="Search sessions" onEnter={() => matches[0] && choose(matches[0])} />
          <div className="choice-list">
            {matches.map((s) => (
              <button key={s.path} aria-current={session === s.path} onClick={() => choose(s)}>
                <span>
                  <small>{[harnessName(s.harness), sessionTime(s.modified_unix)].filter(Boolean).join(" · ")}</small>
                  {s.title || s.label}
                </span>
                {session === s.path && <Check size={17} />}
              </button>
            ))}
            {!matches.length && <p className="empty-line">No matching sessions.</p>}
          </div>
        </Dialog>
      )}
    </div>
  );
}

interface IssueNavigation {
  groups: Group[];
  active: Group;
  onSelect: (group: Group) => void;
}

export function IssuePicker({ groups, active, onSelect }: IssueNavigation) {
  const [open, setOpen] = useState(false);
  const index = groups.indexOf(active);
  if (groups.length < 2) return null;
  return (
    <nav className="pager" aria-label="Issue navigation">
      <button aria-label="Previous issue" title="Previous issue (K)" disabled={index === 0}
        onClick={() => onSelect(groups[index - 1])}><ChevronRight size={17} className="reverse" /></button>
      <button className="issue-select" aria-label="Choose issue" title="All issues" aria-haspopup="dialog" onClick={() => setOpen(true)}>
        <span>Issue {index + 1} of {groups.length}</span><ChevronDown size={14} />
      </button>
      <button aria-label="Next issue" title="Next issue (J)" disabled={index === groups.length - 1}
        onClick={() => onSelect(groups[index + 1])}><ChevronRight size={17} /></button>
      {open && (
        <Dialog title="Review issues" onClose={() => setOpen(false)}>
          <div className="choice-list">
            {groups.map((g) => (
              <button key={g.id} aria-current={g === active} onClick={() => { setOpen(false); onSelect(g); }}>
                <IssueIcon group={g} />
                <span>
                  {queueLabel(g)}
                  <small>{[g.turn > 0 ? `Turn ${g.turn}` : "Session", plural(g.findings.length, "finding"), requestFiles(g)[0]]
                    .filter(Boolean).join(" · ")}</small>
                </span>
                {g === active ? <Check size={17} /> : <ArrowRight size={15} />}
              </button>
            ))}
          </div>
        </Dialog>
      )}
    </nav>
  );
}

export function IssueIcon({ group }: { group: Group }) {
  return ["A2_UNRESOLVED_CHECK_FAILURE", "A3_CONTRADICTED_CLAIM"].includes(group.findings[0].alert.code)
    ? <CircleX size={17} className="tone-danger" />
    : <CircleAlert size={17} className="tone-warn" />;
}

export function Sections({ audit, panel, onSelect }: {
  audit: AuditPayload;
  panel: Panel;
  onSelect: (panel: Panel) => void;
}) {
  return (
    <nav className="sections" aria-label="Session views">
      <button aria-current={panel.kind === "review" ? "page" : undefined} onClick={() => onSelect({ kind: "review" })}>
        Review
      </button>
      {audit.semantic_units.length > 0 && (
        <button aria-current={panel.kind === "file" ? "page" : undefined} onClick={() => onSelect({ kind: "file" })}>
          Files
        </button>
      )}
      {audit.turns.length > 0 && (
        <button aria-current={panel.kind === "timeline" ? "page" : undefined} onClick={() => onSelect({ kind: "timeline" })}>
          Timeline
        </button>
      )}
    </nav>
  );
}

export function Shortcuts({ onClose }: { onClose: () => void }) {
  return (
    <Dialog title="Keyboard shortcuts" onClose={onClose}>
      <dl className="keys">
        {[["Next issue", "J"], ["Previous issue", "K"], ["Review", "1"], ["Changed files", "2"],
          ["Session timeline", "3"], ["Review notes", "N"], ["Keyboard shortcuts", "?"], ["Close a dialog", "Esc"]]
          .map(([action, key]) => <div key={key}><dt>{action}</dt><dd><kbd>{key}</kbd></dd></div>)}
      </dl>
    </Dialog>
  );
}

interface FilesProps {
  audit: AuditPayload;
  file: string | null;
  onFile: (path: string) => void;
  lockedIds: Set<string>;
  judged: boolean;
}

export function FileBrowser({ audit, file, onFile, lockedIds, judged }: FilesProps) {
  const [filter, setFilter] = useState("");
  const coverage = audit.coverage?.status === "available" ? audit.coverage : null;
  const missing = new Set(coverage?.missing_files);
  const fileNote = (path: string) => {
    const report = coverage?.files[path];
    const churn = audit.high_churn_files[path];
    if (report?.uncovered.length) return <small className="tone-danger">{report.uncovered.length} untested</small>;
    if (churn >= 3) return <small>{churn} edits</small>;
    if (report?.covered.length) return <small>{report.covered.length} tested</small>;
    if (missing.has(path)) return <small>Not measured</small>;
  };
  const units = audit.semantic_units.map((unit) => ({
    unit, files: unit.files.filter((path) => path.toLowerCase().includes(filter.trim().toLowerCase())),
  })).filter(({ files }) => files.length);
  return (
    <nav className="file-browser" aria-label="Changed files">
      <Filter value={filter} onChange={setFilter} label="Find a file"
        onEnter={() => units.length > 0 && onFile(units[0].files[0])} />
      <div className="units">
        {!units.length && <p className="empty-line">No matching files.</p>}
        {units.map(({ unit, files }) => {
          const locked = lockedIds.has(unit.id);
          const status = unitStatus(unit, audit.alerts, audit.turns, lockedIds, judged);
          const { name, scope } = unitName(unit);
          return (
            <section key={unit.id}>
              <header>
                <h3>{name} {scope && <small>{scope}</small>}</h3>
                {locked && status.tone !== "lock" && <Lock className="tone-lock" size={15} aria-label="Locked" />}
              </header>
              <Status {...status} />
              {files.map((path) => (
                <button className="file-row" key={path} aria-current={path === file ? "page" : undefined}
                  aria-label={path} onClick={() => onFile(path)}>
                  <FileIcon path={path} /><FilePath path={path} />
                  {fileNote(path)}
                </button>
              ))}
            </section>
          );
        })}
      </div>
      {audit.metrics.outbound_masked_sightings > 0 &&
        <p className="hint">Local privacy log · {plural(audit.metrics.outbound_masked_sightings, "replaced value")}</p>}
    </nav>
  );
}
