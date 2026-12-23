import { useEffect, useRef, useState } from "react";
import { Icon } from "./icons";
import { Asked, Block, type Deeds, Tag, order } from "./items";
import type { Check, File, Item, Picture, Result } from "./types";
import { L, count, say } from "./words";

/** Above this many files, those with nothing open share one row. */
export const MANY = 7;
const LANE = 42;

const at = (x: number) => ({ "--a": x });
const RESULT: Record<Result, () => string> = { pass: () => L("passed", "通过"), fail: () => L("failed", "失败"), ask: () => L("result unknown", "不知道结果") };

/** Rows keep their places while you look. New ones go to the end. */
export function useSteady(keys: string[]): string[] {
  const was = useRef<string[]>([]);
  for (const k of keys) if (!was.current.includes(k)) was.current.push(k);
  return [...keys].sort((a, b) => was.current.indexOf(a) - was.current.indexOf(b));
}

/** True for a moment after the first drawing, in which the picture plays from left to right. */
export function usePlay(): string {
  const [on, set] = useState(true);
  useEffect(() => {
    const timer = window.setTimeout(() => set(false), 1400);
    return () => clearTimeout(timer);
  }, []);
  return on ? " play" : "";
}

/** One check: a thick line while its result holds, a dashed one once the code changed. */
export function CheckRow({ check, item, deeds, dense, busy }: { check: Check; item?: Item; deeds: Deeds; dense: boolean; busy?: boolean }) {
  const last = check.runs.at(-1)!;
  const words = `${RESULT[last[1]]()}${item && !item.off ? `. ${say(item.why)}` : ""}`;
  const block = item && item.kind !== "ask";
  return (
    <li className={`lane${block ? " has-hole" : ""}`} data-check={check.key}>
      <span className="name mono" title={check.dir ? `${check.name} (${check.dir})` : check.name}>
        {check.name}
        {check.dir && <span className="dim"> {check.dir}</span>}
      </span>
      <div className="track">
        {check.segs.map(([a, b, state], i) =>
          // In a long picture a short stretch would only be noise.
          dense && state !== "old" && b < 1 && b - a < 0.02 ? null : <i key={`s${i}`} className={`seg ${state}${b === 1 ? " end" : ""}`} style={{ "--a": a, "--b": b }} />,
        )}
        {check.runs.map(([x, result, part, label, tests], i) => (
          <i
            key={`r${i}`}
            className={`dot ${result}${part ? " part" : ""}${i === check.runs.length - 1 ? " last" : ""}`}
            style={at(x)}
            data-tip={`${label} ${RESULT[result]()}${tests ? L(`, ${count(tests)} tests`, `，${count(tests)} 个测试`) : ""}`}
          >
            {i === check.runs.length - 1 && <Icon name={result === "pass" ? "check" : result === "fail" ? "cross" : "ask"} />}
          </i>
        ))}
      </div>
      {block ? (
        <Block item={item} label={order(item, check)} deeds={deeds} {...(item.kind === "hole" ? { from: check.from, last: last[0] } : {})} />
      ) : item && !item.off ? (
        <Asked item={item} deeds={deeds} />
      ) : (
        <span className="state">{busy && <Icon name="spin" />}</span>
      )}
      <span className="sr">{words}</span>
    </li>
  );
}

export const Counts = ({ file }: { file: File }) =>
  file.same || !(file.plus + file.minus) ? null : (
    <span className="mono">
      {file.plus > 0 && <span className="plus">+{file.plus}</span>}
      {file.minus > 0 && <span className="minus"> −{file.minus}</span>}
    </span>
  );

function FileRow({ file, item, deeds, flat }: { file: File; item?: Item; deeds: Deeds; flat?: boolean }) {
  const hot = item && !item.off;
  const end = file.ticks.at(-1);
  return (
    <li className="lane" data-file={file.path}>
      {flat ? (
        <span className="name mono" title={file.path}>
          {file.name}
        </span>
      ) : (
        <button className="name mono" title={file.path} onClick={() => deeds.show(file.path)}>
          {file.name}
        </button>
      )}
      <div className="track">
        {hot && end !== undefined && <i className="thread" style={at(end)} />}
        {file.ticks.map((x, i) => (
          <i key={i} className={`tick${hot && x === end ? " hot" : ""}`} style={at(x)} />
        ))}
      </div>
      <span className="state">{hot ? <Tag item={item} deeds={deeds} /> : <Counts file={file} />}</span>
    </li>
  );
}

/** What happened around the rows: messages, commits, steps nobody can read. */
export const Around = ({ p, children }: { p: Pick<Picture, "turns" | "commits" | "gaps">; children?: React.ReactNode }) => (
  <div className="over">
    {children}
    {p.turns.map(([x, text, fromHere, waiting], i) => (
      <i key={`t${i}`} className={`turn${fromHere ? " mine" : ""}${waiting ? " wait" : ""}`} style={at(x)}>
        <b data-tip={text} />
      </i>
    ))}
    {p.commits.map(([x, message], i) => (
      <i key={`c${i}`} className="commit" style={at(x)}>
        <b data-tip={message} />
      </i>
    ))}
    {p.gaps.map(([a, b, n], i) => (
      <div key={`g${i}`} className="gap" style={{ "--a": a, "--b": b }}>
        <span>{L(n === 1 ? "1 step unreadable" : `${n} steps unreadable`, `${n} 步读不出`)}</span>
      </div>
    ))}
  </div>
);

/** `guard` is false while nothing keeps values here, and "next" once the user switched that on. */
export function Kept({ p, n, open, guard }: { p: Pick<Picture, "kept">; n: number; open: () => void; guard: boolean | "next" | null }) {
  if (!n && (guard === true || guard === null)) return null;
  return (
    <ul className="group">
      <li className="lane" data-kept>
        <button className="name say" onClick={open}>
          {L("Kept here", "留在本机")}
        </button>
        <div className="track">
          {p.kept.map(([x, source], i) => (
            <i key={i} className="kept" style={at(x)} data-tip={source} />
          ))}
        </div>
        <span className="state">
          {n > 0 ? n : guard === "next" ? L("From the next session", "下个会话起") : (
            <button className="btn sm" onClick={open}>
              {L("Turn on", "开启")}
            </button>
          )}
        </span>
      </li>
    </ul>
  );
}

/** A session, or one block of its board: a row per check, a row per file, and what stayed on this computer. */
export function Tape({ p, open, deeds, kept, busy, more, setMore }: { p: Picture; open: Item[]; deeds: Deeds; kept?: React.ReactNode; busy?: string | null; more: boolean; setMore?: (more: boolean) => void }) {
  const flat = !setMore;
  const play = usePlay();
  const of = (key: string) => open.find((i) => i.key === key);
  const lane = (c: Check) => open.find((i) => i.lane === c.key);
  const inFile = (f: File) => open.find((i) => i.file === f.path);
  const first = <T,>(list: T[], hot: (t: T) => unknown) => [...list].sort((a, b) => Number(!!hot(b)) - Number(!!hot(a)));
  const places = useSteady(first(p.checks, lane).map((c) => c.key));
  const checks = places.map((k) => p.checks.find((c) => c.key === k)!);
  const names = useSteady(first(p.files, inFile).map((f) => f.path));
  const files = names.map((n) => p.files.find((f) => f.path === n)!);
  const many = files.length > MANY && !flat;
  const shown = many && !more ? files.filter(inFile) : files;
  const rest = files.filter((f) => !shown.includes(f));
  const none = of("tests");

  // From the change that made a result old, down to where the blank begins.
  const old = checks.findIndex((c) => lane(c)?.kind === "hole" && !lane(c)!.off && c.state === "old");
  const row = old < 0 ? -1 : shown.findIndex((f) => f.path === checks[old].cause);
  const rows = checks.length + (none ? 1 : 0);
  const drop = old >= 0 && !p.gaps.length && { ...at(checks[old].from), top: old * LANE + 38, height: rows * LANE + 24 + (row < 0 ? shown.length : row) * LANE - (old * LANE + 38) };

  return (
    <section className={`tape${p.dense ? " dense" : ""}${play}`} aria-label={L("What happened", "经过")}>
      <Around p={p} />
      {drop && <i className="drop-line" style={drop} />}
      {rows > 0 && (
        <ul className="group">
          {checks.map((c) => (
            <CheckRow key={c.key} check={c} item={lane(c)} deeds={deeds} dense={p.dense} busy={!!busy && (busy === c.name || busy.startsWith(`${c.name} `))} />
          ))}
          {none && (
            <li className="lane has-hole" data-check="tests">
              <span className="name say">{L("Tests", "测试")}</span>
              <div className="track" />
              <Block item={none} label={order(none)} deeds={deeds} />
              <span className="sr">{say(none.why)}</span>
            </li>
          )}
        </ul>
      )}
      {files.length > 0 && (
        <ul className="group">
          {shown.map((f) => (
            <FileRow key={f.path} file={f} item={inFile(f)} deeds={deeds} flat={flat} />
          ))}
          {many && (
            <li className="lane">
              <button className="name soft" aria-expanded={more} onClick={() => setMore!(!more)}>
                {more ? L("Show less", "收起") : L(rest.length === 1 ? "1 more file" : `${rest.length} more files`, `另外 ${rest.length} 个文件`)}
              </button>
              <div className="track">
                {rest.flatMap((f) => f.ticks.map((x, i) => <i key={`${f.path}${i}`} className="tick" style={at(x)} />))}
              </div>
              <span className="state" />
            </li>
          )}
        </ul>
      )}
      {kept}
    </section>
  );
}
