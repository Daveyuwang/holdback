import { useCallback, useEffect, useRef, useState } from "react";

/* The link that `holdback` opens carries the key of this start and what to show. The key leaves the address bar, and
   the tab keeps it, so that a reload still works. */
const link = new URLSearchParams(location.hash.slice(1));
const KEY = "holdback-watch-key";
if (link.get("token")) sessionStorage.setItem(KEY, link.get("token")!);
const key = sessionStorage.getItem(KEY) ?? "";
export const start = { repo: link.get("repo") ?? "", session: link.get("session") ?? "", board: link.has("board"), example: link.has("example") };

/** Keeps what is shown in the address, so that a reload shows it again. */
export function remember(session: string, example: boolean) {
  const at = new URLSearchParams({ ...(start.repo && { repo: start.repo }), ...(session && { session }), ...(example && { example: "1" }) });
  history.replaceState(null, "", `${location.pathname}#${at}`);
}
remember(start.session, start.example);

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
/** What the page keeps up to date: the list and the open session. */
const live: { list?: Shown; one?: Shown } = {};
/** The page takes a breath between two updates, so that a busy agent does not keep the computer busy too. */
const BREATH = 600;
/** The mark of what cannot be read. The page tries again, less and less often. */
const NONE = "0";
const later = (rest: number) => Math.min(10_000, Math.max(1_000, 2 * rest));
const sleep = (ms: number) => new Promise((done) => setTimeout(done, ms));
let ear: AbortController | null = null;

/** Waits at the server until something is no longer as the page shows it, and asks for that again. One request waits
 * for the whole page, and none while the page is out of sight. */
async function listen() {
  ear?.abort();
  const { signal } = (ear = new AbortController());
  let rest = 0;
  while (!signal.aborted && !document.hidden) {
    const now = Object.entries(live);
    if (!now.length) return;
    await Promise.all(now.map(([, f]) => f.busy));
    if (signal.aborted) return;
    try {
      const { text } = await ask(`/api/news?${now.map(([as, f]) => `${f.ask}&${as}=${f.mark}`).join("&")}`, undefined, signal);
      const news = JSON.parse(text) as Record<string, string>;
      const old = now.filter(([as, f]) => news[as] !== f.mark);
      if (!old.length) continue;
      const from = performance.now();
      await Promise.all(old.map(([, f]) => f.refresh()));
      rest = old.some(([, f]) => f.mark === NONE) ? later(rest) : Math.max(BREATH, 4 * (performance.now() - from));
    } catch (e) {
      if (signal.aborted) return;
      await Promise.all(now.map(([, f]) => f.refresh()));
      if ((e as Problem).kind === "key") return;
      rest = later(rest);
    }
    await sleep(rest);
  }
}
document.addEventListener("visibilitychange", () => (document.hidden ? ear?.abort() : void listen()));

type Answer = Awaited<ReturnType<typeof ask>>;
let ahead: { url: string; answer: Promise<Answer>; got?: Answer } | null = null;
/** Asks for a page before it is shown, so that one follows the other without a gap. A late answer is not waited for: the
 * page is shown and takes it when it comes. */
export function prepare(url: string, most = 150) {
  const mine: typeof ahead = (ahead = { url, answer: ask(url) });
  return Promise.race([mine.answer.then((got) => void (mine.got = got), () => {}), sleep(most)]);
}
/** What was asked for ahead, if it is this. */
const prepared = (url: string | null) => (ahead?.url === url ? ahead : null);

/** The answer to `url`. The list and the open session are kept up to date, anything else is asked for again after
 * `keep` ms or not at all. `data` changes only when the answer does, and stays when an answer fails. */
export function useFeed<T>(url: string | null, keep?: "list" | "one" | number): Feed<T> {
  const [got, set] = useState<{ url: string | null; text: string; data: T | null; problem: Problem | null }>(() => {
    const here = prepared(url)?.got;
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
        const asked = prepared(url)?.answer ?? ask(url);
        ahead = null;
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
  return got.url === url ? { data: got.data, problem: got.problem, refresh } : { data: null, problem: null, refresh };
}
