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

export async function ask(url: string, body?: object): Promise<string> {
  const headers: Record<string, string> = { "x-holdback-secret": key };
  if (body) headers["content-type"] = "application/json";
  let answer: Response;
  try {
    answer = await fetch(url, { headers, ...(body && { method: "POST", body: JSON.stringify(body), keepalive: true }) });
  } catch {
    throw { kind: "gone", text: "" } satisfies Problem;
  }
  const text = await answer.text();
  if (answer.ok) return text;
  let said: { error?: string; evidence?: unknown } = {};
  try {
    said = JSON.parse(text);
  } catch {
    // The status says enough.
  }
  throw { kind: answer.status === 401 ? "key" : "refused", text: said.error ?? `${answer.status}`, unreadable: !!said.evidence } satisfies Problem;
}

export const get = async <T,>(url: string) => JSON.parse(await ask(url)) as T;

/** Asks the program to do something for a session. */
export const act = async <T = object,>(what: string, session: string, more: object = {}) => JSON.parse(await ask("/api/do", { do: what, session, ...more })) as T;

export type Feed<T> = { data: T | null; problem: Problem | null; refresh: () => Promise<void> };

/** Asks for `url` again and again while the page is in view, and less often when answers take long, so that a session of
 * many hours does not keep the computer busy. `data` changes only when the answer does, and stays when an answer fails. */
export function useFeed<T>(url: string | null, pace: (data: T | null) => number): Feed<T> {
  const [got, set] = useState<{ url: string | null; text: string; data: T | null; problem: Problem | null }>({ url: null, text: "", data: null, problem: null });
  const wait = useRef(pace);
  wait.current = pace;
  const again = useRef<() => Promise<void>>(async () => {});

  useEffect(() => {
    if (!url) return;
    let timer = 0;
    let turn = 0;
    let last: T | null = null;
    let text = "";
    const run = async () => {
      const mine = ++turn;
      const asked = performance.now();
      clearTimeout(timer);
      let problem: Problem | null = null;
      try {
        const answer = await ask(url);
        // An answer to an older request than the newest says nothing new.
        if (mine !== turn) return;
        if (answer !== text) last = JSON.parse(answer) as T;
        text = answer;
      } catch (e) {
        if (mine !== turn) return;
        problem = e as Problem;
      }
      set((was) => (was.url === url && was.text === text && was.problem?.kind === problem?.kind ? was : { url, text, data: last, problem }));
      if (!document.hidden) timer = window.setTimeout(run, Math.max(wait.current(last), 10 * (performance.now() - asked)));
    };
    const shown = () => {
      if (!document.hidden) void run();
      else clearTimeout(timer);
    };
    again.current = run;
    void run();
    document.addEventListener("visibilitychange", shown);
    return () => {
      turn = Infinity;
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", shown);
    };
  }, [url]);

  const refresh = useCallback(() => again.current(), []);
  return got.url === url ? { data: got.data, problem: got.problem, refresh } : { data: null, problem: null, refresh };
}
