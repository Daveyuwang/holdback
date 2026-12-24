import { useEffect, useRef, useState } from "react";
import { useBell } from "./bell";
import { Icon } from "./icons";
import { Logo } from "./logo";
import { useChange, useLeave } from "./motion";
import { useSteady } from "./picture";
import type { List, Listed, Project } from "./types";
import { L, choose, useChoice, when } from "./words";

/** Those that ask first, then those with something open, then the newest. */
export const byNeed = (a: Listed, b: Listed) => Number(!!b.asking) - Number(!!a.asking) || Number(b.open > 0) - Number(a.open > 0) || b.at - a.at;

/** Something is open, or there was nothing to look at yet. */
export const pending = ({ sessions }: List) => sessions.length === 0 || sessions.some((s) => s.asking || s.open > 0);

/** How many things are open. It nods when that changes. */
export const Count = ({ n }: { n: number }) => (
  <i ref={useChange(n, { scale: [1.35, 1] }, useLeave<HTMLElement>())} className="n">
    {n}
    <span className="sr">{L(" open", " 件待办")}</span>
  </i>
);

/** An agent waits for the user's answer. */
const Asks = () => (
  <i ref={useLeave<HTMLElement>()} className="n" data-tip={L("Waits for you", "在等你")}>
    ?<span className="sr">{L(" waits for you", " 在等你")}</span>
  </i>
);

/** An agent is at work. */
const Works = () => (
  <i className="pulse">
    <span className="sr">{L("at work", "在干活")}</span>
  </i>
);

/** The same picture, four pixels high. */
const Mini = ({ s }: { s: Listed }) => (
  <span className="mini">
    {s.mini.map(([state, width], i) => (
      <i key={i} className={state} style={{ flex: width }} />
    ))}
  </span>
);

function Choice({ name, options, value }: { name: "lang" | "theme"; options: [value: string, sign: React.ReactNode, label: string][]; value: string }) {
  return (
    <span className="segs" role="group">
      {options.map(([v, sign, label]) => (
        <button key={v} aria-pressed={value === v} aria-label={label} data-tip={label} onClick={() => choose(name, v)}>
          {sign}
        </button>
      ))}
    </span>
  );
}

/** What stayed here, the appearance, the language, the notifications and the documentation. */
export function Keys({ guarded, here, openKept }: { guarded: boolean | null; here: boolean; openKept: () => void }) {
  const { lang, theme } = useChoice();
  const bell = useBell();
  const [menu, setMenu] = useState(false);
  const box = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    if (!menu) return;
    const click = (e: Event) => !box.current?.contains(e.target as Node) && setMenu(false);
    const key = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      setMenu(false);
      box.current?.querySelector("button")?.focus();
    };
    document.addEventListener("click", click);
    document.addEventListener("keydown", key);
    return () => {
      document.removeEventListener("click", click);
      document.removeEventListener("keydown", key);
    };
  }, [menu]);
  const kept = L("Kept on this computer", "留在本机");
  const more = L("Appearance, language and help", "外观、语言和帮助");
  return (
    <>
      <button className={`btn icon keys${guarded === false ? " off" : ""}`} aria-label={kept} data-tip={kept} aria-current={here ? "page" : undefined} onClick={openKept}>
        <Icon name={guarded === false ? "unlock" : "lock"} />
      </button>
      <span className="drop" ref={box}>
        <button className="btn icon" aria-expanded={menu} aria-label={more} data-tip={menu ? undefined : more} onClick={() => setMenu(!menu)}>
          <Icon name="theme" />
        </button>
        {menu && (
          <span className="menu">
            <Choice
              name="theme"
              value={theme}
              options={[
                ["system", <Icon name="screen" />, L("Follow the system", "跟随系统")],
                ["light", <Icon name="sun" />, L("Light", "浅色")],
                ["dark", <Icon name="moon" />, L("Dark", "深色")],
              ]}
            />
            <Choice
              name="lang"
              value={lang}
              options={[
                ["zh", "中", "中文"],
                ["en", "EN", "English"],
              ]}
            />
            {bell.able && (
              <button className="docs" role="switch" aria-checked={bell.on} data-tip={L("When an agent stops or waits for you", "agent 停下或等你的时候")} onClick={() => void bell.set(!bell.on)}>
                {L("Notifications", "通知")}
                <i className="switch" />
              </button>
            )}
            <a className="docs" href={`https://daveyuwang.github.io/holdback/${lang}/`} target="_blank" rel="noreferrer">
              {L("Documentation", "文档")}
              <Icon name="out" />
            </a>
          </span>
        )}
      </span>
    </>
  );
}

/** The other projects of this computer, by name: where an agent waits, how much is open, and where one is at work. */
const Others = ({ projects, next, enter }: { projects: Project[]; next: string | null; enter: (repo: string) => void }) => (
  <nav className="others" aria-label={L("Other projects", "其他项目")}>
    {projects.map((p) => (
      <button key={p.repo} title={p.repo} aria-busy={p.repo === next} onClick={() => enter(p.repo)}>
        <span className="mono">{p.name}</span>
        {p.running > 0 && <Works />}
        {p.asks > 0 ? <Asks /> : !!p.open && <Count n={p.open} />}
      </button>
    ))}
  </nav>
);

/** The sessions of the project, those with something open first. They keep their places while you look. */
export function Rail({ list, current, kept, pick, open, keys, leave, projects, next, enter }: { list: List; current: string; kept: boolean; pick: (id: string) => void; open: boolean; keys: React.ReactNode; leave: () => void; projects: Project[]; next: string | null; enter: (repo: string) => void }) {
  const order = useSteady([...list.sessions].sort(byNeed).map((s) => s.id));
  return (
    <aside className={`rail${open ? " open" : ""}`}>
      <div className="brand">
        <Logo open={pending(list)} />
        {keys}
      </div>
      <p className="proj mono" title={list.repo}>
        <span ref={useChange(list.repo, { opacity: [0, 1], translate: ["0 5px", "0 0"] })}>{list.name}</span>
        {list.example && (
          <button className="chip" aria-label={L("Close the example", "关闭示例")} data-tip={L("Close the example", "关闭示例")} onClick={leave}>
            {L("Example", "示例")}
            <Icon name="cross" />
          </button>
        )}
      </p>
      <nav aria-label={L("Sessions", "会话")}>
        {order.map((id) => {
          const s = list.sessions.find((x) => x.id === id)!;
          return (
            <button key={id} className="ses" title={s.title} aria-current={id !== current ? undefined : kept ? "true" : "page"} onClick={() => pick(id)}>
              <b>{s.title}</b>
              {s.asking ? <Asks /> : s.open > 0 && <Count n={s.open} />}
              <Mini s={s} />
              <small>
                {s.running && <Works />}
                {s.who}&ensp;{when(s.at)}
                {s.tree && <span className="tree mono">{s.tree}</span>}
              </small>
            </button>
          );
        })}
      </nav>
      {projects.length > 0 && <Others projects={projects} next={next} enter={enter} />}
    </aside>
  );
}
