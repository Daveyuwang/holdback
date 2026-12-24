import { useCallback, useEffect, useRef, useState } from "react";

/* The link that `holdback` opens carries the key of this start and what to show. The key leaves the address bar, and
   the tab keeps it, so that a reload still works. */
const link = new URLSearchParams(location.hash.slice(1));
const KEY = "holdback-watch-key";
if (link.get("token")) sessionStorage.setItem(KEY, link.get("token")!);
const key = sessionStorage.getItem(KEY) ?? "";
export const start = { repo: link.get("repo") ?? "", session: link.get("session") ?? "", board: link.has("board"), example: link.has("example") };

/** Keeps what is shown in the address, so that a reload shows it again. */
export function remember(repo: string, session: string, example: boolean) {
  const at = new URLSearchParams({ ...(repo && { repo }), ...(session && { session }), ...(example && { example: "1" }) });
  history.replaceState(null, "", `${location.pathname}#${at}`);
}
remember(start.repo, start.session, start.example);

/** Why there is no answer: the key is not of this start, nobody answers, or the program says why. */
export type Problem = { kind: "key" | "gone" | "refused"; text: string; unreadable?: boolean };

export async function ask(url: string, body?: object, signal?: AbortSignal): Promise<{ text: string; mark: string }> {
  const headers: Record<string, string> = { "x-holdback-secret": key };
  if (body) headers["content-type"] = "application/json";
  let answer: Response;
  try {
    answer = await fetch(url, { headers, signal, ...(body && { method: "POST", body: JSON.stringify(body), keepalive: true }) });
  } catch {
    throw { kind: "gone", text: "" } satisfies Problem;
  }
  const text = await answer.text();
  if (answer.ok) return { text, mark: answer.headers.get("x-holdback-mark") ?? "" };
  let said: { error?: string; evidence?: unknown } = {};
  try {
    said = JSON.parse(text);
  } catch {
    // The status says enough.
  }
  throw { kind: answer.status === 401 ? "key" : "refused", text: said.error ?? `${answer.status}`, unreadable: !!said.evidence } satisfies Problem;
}

export const get = async <T,>(url: string) => JSON.parse((await ask(url)).text) as T;

/** Asks the program to do something for a session. */
export const act = async <T = object,>(what: string, session: string, more: object = {}) => JSON.parse((await ask("/api/do", { do: what, session, ...more })).text) as T;

export type Feed<T> = { data: T | null; problem: Problem | null; refresh: () => Promise<void> };

/** An answer that is on the page: what was asked, and the mark of the state that it shows. */
type Shown = { ask: string; mark: string; busy: Promise<void>; refresh: () => Promise<void> };
/** What the page keeps up to date: the list, the open session and all projects. */
const live: { list?: Shown; one?: Shown; around?: Shown } = {};
/** The page takes a breath between two updates, so that a busy agent does not keep the computer busy too. */
const BREATH = 600;
/** The mark of what cannot be read. The page tries again, less and less often. */
const NONE = "0";
const later = (rest: number) => Math.min(10_000, Math.max(1_000, 2 * rest));
const sleep = (ms: number) => new Promise((done) => setTimeout(done, ms));
let ear: AbortController | null = null;

/** Waits at the server until something is no longer as the page shows it, and asks for that again. One request waits
 * for the whole page. Out of sight, only the last tab goes on, for what calls the user. */
async function listen() {
  ear?.abort();
  const { signal } = (ear = new AbortController());
  let rest = 0;
  while (!signal.aborted) {
    const away = document.hidden;
    const now = Object.entries(live).filter(([as]) => !away || (as === "around" && last));
    if (!now.length) return;
    await Promise.all(now.map(([, f]) => f.busy));
    if (signal.aborted) return;
    try {
      const { text } = await ask(`/api/news?${away ? "away=1&" : ""}${now.map(([as, f]) => `${f.ask}&${as}=${f.mark}`).join("&")}`, undefined, signal);
      const news = JSON.parse(text) as Record<string, string>;
      const old = now.filter(([as, f]) => news[as] !== f.mark);
      if (!old.length) continue;
      const from = performance.now();
      await Promise.all(old.map(([, f]) => f.refresh()));
      rest = old.some(([, f]) => f.mark === NONE) ? later(rest) : away ? 0 : Math.max(BREATH, 4 * (performance.now() - from));
    } catch (e) {
      if (signal.aborted) return;
      await Promise.all(now.map(([, f]) => f.refresh()));
      if ((e as Problem).kind === "key") return;
      rest = later(rest);
    }
    // Browsers let the timers of a page out of sight wait for a minute.
    if (rest) await sleep(rest);
  }
}
document.addEventListener("visibilitychange", () => void listen());

/** Whether this tab is the one that was in front last. Browsers have few connections for all tabs of a page. */
let last = false;
let queue: AbortController | undefined;
export const isLast = () => last;
function come(front: boolean) {
  queue?.abort();
  queue = front ? undefined : new AbortController();
  const stay = () => {
    last = true;
    if (document.hidden) void listen();
    return new Promise<void>(() => {});
  };
  navigator.locks?.request("holdback-last", queue ? { signal: queue.signal } : { steal: true }, stay).catch(() => {
    if (!last) return;
    // Another tab came to the front.
    last = false;
    if (document.hidden) ear?.abort();
    come(false);
  });
}
come(document.hasFocus());
addEventListener("focus", () => last || come(true));

type Answer = Awaited<ReturnType<typeof ask>>;
const ahead = new Map<string, { answer: Promise<Answer>; got?: Answer }>();
/** Asks for what will be shown next, so that one follows the other without a gap. After `most` ms the page goes on and
 * takes the answer when it comes. */
export function prepare<T>(url: string, most = 150): Promise<T | undefined> {
  const mine: { answer: Promise<Answer>; got?: Answer } = { answer: ask(url) };
  ahead.set(url, mine);
  const got = (a: Answer) => JSON.parse((mine.got = a).text) as T;
  return Promise.race([mine.answer.then(got, () => undefined), sleep(most).then(() => undefined)]);
}

/** The answer to `url`. What `keep` names is kept up to date, anything else is asked for again after `keep` ms or not
 * at all. `data` changes only when the answer does, and stays when an answer fails. */
export function useFeed<T>(url: string | null, keep?: keyof typeof live | number): Feed<T> {
  const [got, set] = useState<{ url: string | null; text: string; data: T | null; problem: Problem | null }>(() => {
    const here = ahead.get(url ?? "")?.got;
    return { url: here ? url : null, text: here?.text ?? "", data: here ? (JSON.parse(here.text) as T) : null, problem: null };
  });
  const again = useRef<() => Promise<void>>(async () => {});

  useEffect(() => {
    if (!url) return;
    let turn = 0;
    let last: T | null = null;
    let text = "";
    const run = async () => {
      const mine = ++turn;
      let problem: Problem | null = null;
      try {
        const asked = ahead.get(url)?.answer ?? ask(url);
        ahead.delete(url);
        const answer = await asked;
        // An answer to an older request than the newest says nothing new.
        if (mine !== turn) return;
        if (answer.text !== text) last = JSON.parse(answer.text) as T;
        text = answer.text;
        me.mark = answer.mark;
      } catch (e) {
        if (mine !== turn) return;
        problem = e as Problem;
        me.mark = NONE;
      }
      set((was) => (was.url === url && was.text === text && was.problem?.kind === problem?.kind ? was : { url, text, data: last, problem }));
    };
    const me: Shown = { ask: url.split("?")[1] ?? "", mark: "", busy: Promise.resolve(), refresh: () => (me.busy = run()) };
    const look = () => document.hidden || void me.refresh();
    const timer = typeof keep === "number" ? setInterval(look, keep) : undefined;
    again.current = me.refresh;
    void me.refresh();
    document.addEventListener("visibilitychange", look);
    if (typeof keep === "string") {
      live[keep] = me;
      void listen();
    }
    return () => {
      turn = Infinity;
      clearInterval(timer);
      document.removeEventListener("visibilitychange", look);
      if (typeof keep === "string" && live[keep] === me) delete live[keep];
    };
  }, [url]);

  const refresh = useCallback(() => again.current(), []);
  if (got.url === url) return { data: got.data, problem: got.problem, refresh };
  const here = ahead.get(url ?? "")?.got;
  return { data: here ? (JSON.parse(here.text) as T) : null, problem: null, refresh };
}
