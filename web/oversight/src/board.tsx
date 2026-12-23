import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useFeed } from "./api";
import { Icon } from "./icons";
import { Block, type Deeds, Tag, order } from "./items";
import { Around, CheckRow, Tape, usePlay } from "./picture";
import type { Board as Data, Item, Job, Part, Row, Series, Session } from "./types";
import { L, clock, count, say } from "./words";

const JOB: Record<Job["state"], () => string> = {
  pass: () => L("tests passed since", "之后测试通过"),
  wait: () => L("no test passed since", "之后没有测试通过"),
  plain: () => L("no code changed", "没有改代码"),
  now: () => L("under way", "进行中"),
};
const STATE: Record<Row["state"], () => string> = { done: () => L("done", "做完了"), now: () => L("in progress", "进行中"), later: () => L("not started", "还没开始") };

/** Full hours for the axis, far enough apart to be read, and not under the eye. */
export function hours(board: Data, room: number): [number, number][] {
  const { clock: knots, seen } = board;
  if (knots.length < 2) return [];
  const [first, last] = [knots[0][0], knots.at(-1)![0]];
  const x = (t: number) => {
    const i = knots.findIndex(([k]) => k >= t);
    const [a, b] = [knots[Math.max(0, i - 1)], knots[i]];
    return b[0] === a[0] ? b[1] : a[1] + ((t - a[0]) / (b[0] - a[0])) * (b[1] - a[1]);
  };
  const near = 58 / Math.max(room, 200);
  const zone = new Date(first * 1000).getTimezoneOffset() * 60;
  for (const step of [0.25, 0.5, 1, 2, 3, 6, 12, 24, 48].map((h) => h * 3600)) {
    const out: [number, number][] = [];
    for (let t = Math.ceil((first - zone) / step) * step + zone; t < last; t += step) out.push([t, x(t)]);
    const free = out.filter(([, p]) => p > near / 3 && p < 1 - near / 2 && (!seen || Math.abs(p - seen[0]) > near * 1.2));
    if (free.length * near < 0.75 && free.every(([, p], i) => !i || p - free[i - 1][1] > near)) return free;
  }
  return [];
}

function Steps({ row, item, deeds, open, pick }: { row: Row; item?: Item; deeds: Deeds; open: number | null; pick: (k: number) => void }) {
  const name = row.fold ? L(`${row.fold} earlier steps`, `之前的 ${row.fold} 步`) : row.text;
  return (
    <li className={`lane${item ? " has-hole" : ""}`} data-row={row.state}>
      <span className={`name say step ${row.state}`} title={name}>
        {row.number !== null && <b>{row.number}</b>}
        <span>{name}</span>
      </span>
      <div className="track">
        {row.jobs.map((j) => {
          const time = `${clock(j.from)}–${j.state === "now" ? "" : clock(j.to)}`;
          return (
            <button
              key={j.k}
              className={`job ${j.state}${open === j.k ? " on" : ""}`}
              style={{ "--a": j.a, "--b": j.b }}
              aria-pressed={open === j.k}
              aria-label={`${time}, ${JOB[j.state]()}`}
              data-tip={`${time} ${JOB[j.state]()}`}
              disabled={j.empty}
              onClick={() => pick(j.k)}
            />
          );
        })}
        {row.bad.map(([x, label], i) => (
          <i key={i} className="dot fail" style={{ "--a": x }} data-tip={`${label} ${L("failed", "失败")}`} />
        ))}
      </div>
      {item ? <Block item={item} label={order(item)} deeds={deeds} from={row.from ?? 0} /> : <span className="state" />}
      <span className="sr">
        {STATE[row.state]()}
        {item && !item.off && `. ${say(item.why)}`}
      </span>
    </li>
  );
}

/** A number over time. A drop that is still open is drawn yellow. */
function Numbers({ series, item, deeds }: { series: Series; item?: Item; deeds: Deeds }) {
  const { points, goal } = series;
  const all = points.map((p) => p[1]).concat(goal ?? []);
  const [lo, hi] = [Math.min(...all), Math.max(...all)];
  const y = (v: number) => (hi === lo ? 50 : 92 - ((v - lo) / (hi - lo)) * 84);
  const path = (l: Series["points"], to: number) => l.map(([x, v], i) => `${x * 1000},${y(v)} ${(l[i + 1]?.[0] ?? to) * 1000},${y(v)}`).join(" ");
  const drop = item ? points.findIndex(([, v], i) => i > 0 && v < points[i - 1][1]) : -1;
  const last = points.at(-1);
  return (
    <li className="lane num" data-number={series.label.en}>
      <span className="name say">
        <span className="what">{say(series.label)}</span>
        <span className="val">
          {last ? count(last[1]) : ""}
          {goal !== null && <span className="goal">/{count(goal)}</span>}
        </span>
      </span>
      <div className="track" data-tip={L(`From ${series.cmd}`, `来自 ${series.cmd}`)}>
        {points.length > 0 && (
          <svg className="line" style={{ "--a": 0 }} viewBox="0 0 1000 100" preserveAspectRatio="none" aria-hidden="true">
            {goal !== null && <path className="aim" d={`M0 ${y(goal)}H1000`} />}
            <polyline points={path(drop > 0 ? points.slice(0, drop) : points, drop > 0 ? points[drop][0] : 1)} />
            {drop > 0 && <polyline className={item!.off ? "" : "warn"} points={`${points[drop][0] * 1000},${y(points[drop - 1][1])} ${path(points.slice(drop), 1)}`} />}
          </svg>
        )}
      </div>
      <span className="state">{item && !item.off && <Tag item={item} deeds={deeds} />}</span>
    </li>
  );
}

/** One block of the board, opened in place: the same picture as for a short session. */
function Opened({ s, k, deeds }: { s: Session; k: number; deeds: Deeds }) {
  const url = `/api/session?session=${encodeURIComponent(s.id)}&view=board&part=${k}`;
  const { data, refresh } = useFeed<Part>(url, () => 60_000);
  const box = useRef<HTMLElement>(null);
  useEffect(() => void refresh(), [s, refresh]);
  useEffect(() => {
    if (data) box.current?.scrollIntoView({ block: "nearest", behavior: matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth" });
  }, [!data]);
  if (!data) return null;
  return (
    <section className="part" ref={box}>
      <h2>
        {data.title}
        <time>
          {clock(data.from)}–{clock(data.to)}
        </time>
      </h2>
      <Tape key={k} p={data} open={[]} deeds={deeds} more />
    </section>
  );
}

/** The same session from further away: a row per step of the agent's plan, clock time from left to right. */
export function Board({ s, board, deeds, block, setBlock, follow, kept }: { s: Session; board: Data; deeds: Deeds; block: number | null; setBlock: (k: number | null) => void; follow: () => void; kept: React.ReactNode }) {
  const play = usePlay();
  const axis = useRef<HTMLDivElement>(null);
  const [room, setRoom] = useState(700);
  // Measured before the first drawing, so that the hours never jump.
  useLayoutEffect(() => {
    setRoom(axis.current!.clientWidth);
    const watch = new ResizeObserver(([e]) => setRoom(e.contentRect.width));
    watch.observe(axis.current!);
    return () => watch.disconnect();
  }, []);
  const of = (key: string | null) => s.open.find((i) => i.key === key);
  const { seen } = board;
  // What is open about a check has its row here too. A step or a number shows the rest.
  const checks = s.checks.filter((c) => s.open.some((i) => i.lane === c.key));
  const none = of("tests");
  return (
    <section className={`tape board${play}`} aria-label={L("What happened", "经过")}>
      <div className="axis" aria-hidden="true">
        <div ref={axis}>
          {hours(board, room).map(([t, x]) => (
            <span key={t} style={{ "--a": x }}>
              {clock(t)}
            </span>
          ))}
          {seen && (
            <i className="seen" style={{ "--a": seen[0] }} data-tip={L("You last looked here", "你上次看到这里")}>
              <Icon name="eye" />
              {clock(seen[1])}
            </i>
          )}
        </div>
      </div>
      <Around p={{ turns: s.turns.filter((t) => t[2]), commits: [], gaps: s.gaps }}>{seen && <i className="past" style={{ "--b": seen[0] }} />}</Around>
      <ul className="group">
        {board.rows.map((r, i) => (
          <Steps key={r.number ? `n${r.number}` : `${i}${r.text}`} row={r} item={of(r.item)} deeds={deeds} open={block} pick={(k) => setBlock(k === block ? null : k)} />
        ))}
      </ul>
      {block !== null && <Opened s={s} k={block} deeds={deeds} />}
      {(checks.length > 0 || none) && (
        <ul className="group">
          {checks.map((c) => (
            <CheckRow key={c.key} check={c} item={s.open.find((i) => i.lane === c.key)} deeds={deeds} dense />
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
      <ul className="group">
        {board.numbers.map((n) => (
          <Numbers key={n.label.en} series={n} item={of(n.item)} deeds={deeds} />
        ))}
        <li className="lane more">
          <button className="name soft" aria-label={L("Track another number", "再看一个数")} data-tip={L("Track another number", "再看一个数")} onClick={follow}>
            <Icon name="plus" />
          </button>
        </li>
      </ul>
      {kept}
    </section>
  );
}
