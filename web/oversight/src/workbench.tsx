import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { type Problem, act, prepare, remember, start, useFeed } from "./api";
import { useCalls, what } from "./bell";
import { Empty } from "./empty";
import { HeldPage, guards } from "./held";
import { Icon } from "./icons";
import { Sign, icon } from "./logo";
import { Notes, Tips, Trouble, Wait, jump, land } from "./notes";
import { Count, Keys, Rail, byNeed, pending } from "./rail";
import { type Draft, SessionPage, page } from "./session";
import type { Around, List } from "./types";
import { L, useChoice } from "./words";

function useMedia(query: string): boolean {
  const [media] = useState(() => matchMedia(query));
  return useSyncExternalStore(
    (tell) => {
      media.addEventListener("change", tell);
      return () => media.removeEventListener("change", tell);
    },
    () => media.matches,
  );
}

/** `/` goes to the box, `j` and `k` to the next and the previous thing that is open. */
function useKeys() {
  useEffect(() => {
    const press = (e: KeyboardEvent) => {
      if ((e.target as Element).closest?.("textarea, input") || e.metaKey || e.ctrlKey || e.altKey) return;
      if (e.key === "/") {
        const box = document.querySelector<HTMLTextAreaElement>("#say");
        if (!box) return;
        e.preventDefault();
        box.focus();
        box.setSelectionRange(box.value.length, box.value.length);
      } else if (e.key === "j" || e.key === "k") {
        // A thing with a row in the picture and a card below is visited once, on its row.
        const all = [...document.querySelectorAll<HTMLElement>("[data-open]")].filter((x, i, l) => l.findIndex((y) => y.dataset.open === x.dataset.open) === i);
        const i = all.indexOf(document.activeElement as HTMLElement);
        const next = all[Math.max(0, Math.min(all.length - 1, i + (e.key === "j" ? 1 : -1)))];
        next?.focus();
        next?.scrollIntoView({ block: "nearest" });
      }
    };
    document.addEventListener("keydown", press);
    return () => document.removeEventListener("keydown", press);
  }, []);
}

/** The made-up project, in the language of the page. It is made when someone asks for it first. */
function useExample() {
  const { lang } = useChoice();
  const [wanted, want] = useState(start.example);
  const [made, set] = useState<{ repo: string; session: string } | null>(null);
  const [problem, fail] = useState<Problem | null>(null);
  useEffect(() => {
    if (!wanted) return set(null);
    let on = true;
    act<{ repo: string; session: string }>("example", "", { lang }).then((e) => on && set(e), (e) => on && fail(e as Problem));
    return () => {
      on = false;
    };
  }, [wanted, lang]);
  return { wanted, want, made, problem };
}

const name = (path: string) => path.split("/").at(-1);
/** Where the sessions of a project come from, and what goes on in all projects. */
const from = (what: "sessions" | "projects", repo: string) => `/api/${what}${repo && `?repo=${encodeURIComponent(repo)}`}`;

export function Workbench() {
  useChoice();
  useKeys();
  const example = useExample();
  // Another project than the one that holdback was started in, or than the first one of the example.
  const [other, setOther] = useState<string | null>(null);
  useEffect(() => setOther(null), [example.made]);
  const repo = other ?? (example.wanted ? example.made?.repo : start.repo);
  const { data, problem: missing, refresh } = useFeed<List>(repo === undefined ? null : from("sessions", repo), "list");
  const { data: around } = useFeed<Around>(repo === undefined ? null : from("projects", repo), "around");
  const problem = example.problem ?? missing;
  // While the example is made, what was there before stays.
  const last = useRef<List | null>(null);
  if (data) last.current = data;
  const list = data ?? last.current;
  const [picked, pick] = useState(start.session);
  const [kept, showKept] = useState(false);
  // The page that stays until the next one is there.
  const [stay, setStay] = useState<{ id: string; kept: boolean } | null>(null);
  const turn = useRef(0);
  // The project that comes next, while its sessions are read.
  const [next, setNext] = useState<string | null>(null);
  // The protection was switched on in this visit. It covers the next session, and none that is here.
  const [fresh, setFresh] = useState(false);
  const [menu, setMenu] = useState(false);
  const [drafts, setDrafts] = useState<Record<string, Draft | undefined>>({});
  const slim = useMedia("(max-width: 860px)");
  // The example has the same sessions in each language. Anything else that is asked for may lie outside the list.
  const there = list?.example ? list.sessions.find((s) => name(s.id) === name(picked))?.id ?? example.made?.session : picked;
  const first = useRef("");
  if (list && !list.sessions.some((s) => s.id === first.current)) first.current = [...list.sessions].sort(byNeed)[0]?.id ?? "";
  const id = there || first.current;
  const total = list?.sessions.reduce((n, s) => n + s.open, 0) ?? 0;

  const call = useCalls(around, (c) => void enter(c.repo, c.id));
  const tab = call ? `${call.name} ${what(call)}` : `${total ? `(${total}) ` : ""}holdback`;
  const door = !list || pending(list);
  useEffect(() => {
    document.title = tab;
    document.querySelector<HTMLLinkElement>("link[rel=icon]")!.href = icon(door, !!call);
  }, [tab, door, !!call]);
  useEffect(() => {
    // The folder of the example does not outlive this start of holdback.
    remember(example.wanted ? start.repo : (repo ?? ""), id, example.wanted);
  }, [repo, id, example.wanted]);

  /** The next page is there. */
  function arrive() {
    setStay(null);
    requestAnimationFrame(() => {
      scrollTo(0, 0);
      document.querySelector(".main")?.scrollTo(0, 0);
    });
  }
  async function go(toKept: boolean, to = id) {
    const mine = ++turn.current;
    const now = stay ?? { id, kept };
    const same = toKept === now.kept && to === now.id;
    setNext(null);
    setStay(same ? null : now);
    showKept(toKept);
    pick(to);
    setMenu(false);
    if (!same && to) await prepare(toKept ? guards(list!.repo, to) : page(to));
    if (mine !== turn.current) return;
    if (slim || toKept) jump();
    if (same) land(document.querySelector("h1"));
    arrive();
  }
  /** Shows another project, at the session `to` or at the one that needs the user most. */
  async function enter(there: string, to = "") {
    if (there === list!.repo) return go(false, to || id);
    const mine = ++turn.current;
    setNext(there);
    const found = await prepare<List>(from("sessions", there), 20_000);
    const first = to || ([...(found?.sessions ?? [])].sort(byNeed)[0]?.id ?? "");
    if (first) await prepare(page(first), 20_000);
    if (mine !== turn.current) return;
    setNext(null);
    setOther(there);
    showKept(false);
    pick(first);
    setMenu(false);
    jump();
    arrive();
  }

  // Without the key of this start, nothing here will ever be new again.
  if (problem?.kind === "key" || (problem && !list))
    return (
      <main className="main">
        <Trouble problem={problem} />
      </main>
    );
  if (!list)
    return (
      <main className="main">
        <Wait />
      </main>
    );

  const at = stay ?? { id, kept };
  const keys = <Keys guarded={list.guarded} here={kept} openKept={() => void go(!kept)} />;
  const title = list.sessions.find((s) => s.id === id)?.title ?? "holdback";

  return (
    <>
      {slim && (
        <div className="topbar">
          <button className="cur" aria-expanded={menu} onClick={() => setMenu(!menu)}>
            <Sign open={door} />
            <span>{kept ? L("Kept here", "留在本机") : title}</span>
            {total > 0 && <Count n={total} />}
            <Icon name="down" />
          </button>
          {keys}
        </div>
      )}
      <div className="app">
        <Rail list={list} current={id} kept={kept} pick={(to) => void go(false, to)} open={menu} keys={slim ? null : keys} leave={() => (example.want(false), void go(false, start.example ? "" : start.session))} projects={around?.projects ?? []} next={next} enter={(to) => void enter(to)} />
        <main className="main" aria-busy={!!stay}>
          {!at.kept && !at.id && <Empty busy={example.wanted} open={() => example.want(true)} />}
          {!at.kept && at.id && (
            <SessionPage key={at.id} id={at.id} board={start.board && at.id === start.session} draft={drafts[at.id]} edit={(change) => setDrafts((d) => ({ ...d, [at.id]: change(d[at.id]) }))} guard={fresh && list.guarded ? "next" : list.guarded} showKept={() => void go(true)} changed={() => void refresh()} />
          )}
          {at.kept && (
            <HeldPage
              key={at.id}
              session={at.id}
              repo={list.repo}
              changed={(on) => {
                setFresh(on);
                void refresh();
              }}
            />
          )}
        </main>
      </div>
      <Notes />
      <Tips />
    </>
  );
}
