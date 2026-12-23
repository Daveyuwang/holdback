import { useEffect, useState } from "react";
import { Icon } from "./icons";
import { type Deeds, answers, useTurn } from "./items";
import { Counts, MANY, useSteady } from "./picture";
import type { File, Item, Line, Lines } from "./types";
import { L, say } from "./words";

const WORDS = /\b(fn|let|const|if|else|return|export|function|for|in|as|match|def|class|import|from|raise|struct|type|func)\b/g;

/** Words of the language in bold, as a plain hint of its structure. */
function paint(text: string) {
  return text.split(WORDS).map((t, i) => (i % 2 ? <strong key={i}>{t}</strong> : t));
}

const SIGN: Record<string, string> = { a: "+", d: "−" };

function Code({ line, hot }: { line: Line; hot: boolean }) {
  const [kind, n, text, ran, mark] = line;
  if (kind === "…")
    return (
      <div className="cut">
        <i />
        <b>⋯</b>
        <s />
        <span />
      </div>
    );
  const chars = [...text];
  const [a, b] = hot && mark ? mark : [0, 0];
  return (
    <div className={`${kind.trim()}${ran === 1 ? " hit" : ran === 0 && hot ? " miss" : ""}`}>
      <i />
      <b>{n}</b>
      <s>{SIGN[kind] ?? " "}</s>
      <span>
        {b > a ? (
          <>
            {paint(chars.slice(0, a).join(""))}
            <span className="mark">{paint(chars.slice(a, b).join(""))}</span>
            {paint(chars.slice(b).join(""))}
          </>
        ) : (
          paint(text)
        )}
      </span>
    </div>
  );
}

/** The change of one file, with the two answers to what is open about it. */
function Change({ file, item, deeds, shut, toggle, lines, whole }: { file: File; item?: Item; deeds: Deeds; shut: boolean; toggle: () => void; lines: Lines | null; whole: () => void }) {
  const hot = !!item && !item.off;
  const [ask, keep] = item ? answers(item) : ["", ""];
  const place = useTurn(!!item?.off);
  return (
    <article className={`file${shut ? " shut" : ""}`} id={`f-${file.path}`}>
      <header>
        <button className="path" aria-expanded={!shut} onClick={toggle} disabled={file.same && !item}>
          <Icon name="next" />
          <code>
            <span className="dim">{file.dir}</span>
            {file.name}
          </code>
        </button>
        {!item ? (
          <span className="count">
            <Counts file={file} />
          </span>
        ) : item.off ? (
          <button className="btn sm" ref={place} onClick={() => deeds.dismiss(item, false)}>
            {L("Dismissed", "已忽略")}
            <Icon name="undo" />
          </button>
        ) : item.busy ? (
          <span className="count">
            <Icon name="spin" />
          </span>
        ) : (
          <>
            <button className="btn sm ask" ref={place} data-open={item.key} data-tip={say(item.why)} onClick={() => deeds.send(item)}>
              <Icon name="up" />
              {ask}
            </button>
            <button className="btn sm" onClick={() => deeds.dismiss(item, true)}>
              <Icon name="check" />
              {keep}
            </button>
          </>
        )}
      </header>
      {!shut && lines && (
        <div className="diff" tabIndex={0} role="region" aria-label={file.path}>
          {lines.lines.map((l, i) => (
            <Code key={i} line={l} hot={hot} />
          ))}
          {lines.more && (
            <button className="all" onClick={whole}>
              {L("Show the whole change", "展开全部改动")}
            </button>
          )}
        </div>
      )}
    </article>
  );
}

/** The changes, those with something open first. The rest stay folded, and are out of the way when there are many. */
export function Files({ files, open, deeds, more, setMore, opened, setOpened, read }: { files: File[]; open: Item[]; deeds: Deeds; more: boolean; setMore?: (more: boolean) => void; opened: Record<string, boolean>; setOpened: (path: string, open: boolean) => void; read: (path: string) => Promise<Lines> }) {
  const [whole, setWhole] = useState<string[]>([]);
  const [lines, setLines] = useState<Record<string, Lines>>({});
  const of = (f: File) => open.find((i) => i.file === f.path);
  const wanted = files.filter((f) => whole.includes(f.path) || (opened[f.path] && !f.rows)).map((f) => f.path);
  // Read again whenever the session says something new, since the file may have changed.
  useEffect(() => {
    let on = true;
    for (const path of wanted) void read(path).then((l) => on && setLines((was) => ({ ...was, [path]: l })), () => {});
    return () => {
      on = false;
    };
  }, [files, wanted.join("\n")]);
  const list = useSteady([...files].sort((a, b) => Number(!!of(b)) - Number(!!of(a))).map((f) => f.path)).map((path) => files.find((f) => f.path === path)!);
  const shown = files.length > MANY && !more ? list.filter((f) => of(f) || opened[f.path]) : list;
  if (!files.length) return null;
  return (
    <section className="files" aria-label={L("Changes", "改动")}>
      {shown.map((f) => {
        const item = of(f);
        const show = opened[f.path] ?? (!!item && !item.off);
        return <Change key={f.path} file={f} item={item} deeds={deeds} shut={!show} toggle={() => setOpened(f.path, !show)} lines={(wanted.includes(f.path) && lines[f.path]) || f.rows} whole={() => setWhole([...whole, f.path])} />;
      })}
      {setMore && files.length > MANY && (
        <button className="btn sm rest" aria-expanded={more} onClick={() => setMore(!more)}>
          {more ? L("Show less", "收起") : L(`${files.length - shown.length} more files`, `另外 ${files.length - shown.length} 个文件`)}
        </button>
      )}
    </section>
  );
}
