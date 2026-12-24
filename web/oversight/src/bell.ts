import { useEffect, useRef, useState } from "react";
import { isLast } from "./api";
import { tell } from "./notes";
import type { Around, Call } from "./types";
import { L, choose, say, useChoice } from "./words";

/* While the user looks at something else, the tab says when an agent stops or asks. With their leave the computer says
   it too. */
const able = "Notification" in window;
const away = () => document.hidden || !document.hasFocus();

export const what = (c: Call) => (c.kind === "asks" ? L("waits for you", "在等你") : L("stopped", "停下了"));

let shown: Notification[] = [];
function call(title: string, body: string, tag: string, go = () => {}) {
  const note = new Notification(title, { body, tag });
  note.onclick = () => {
    window.focus();
    note.close();
    go();
  };
  shown.push(note);
}

/** Whether the computer calls, and a way to change that. The browser asks the user first, and has the last word. */
export function useBell() {
  const { bell } = useChoice();
  const on = able && bell === "on" && Notification.permission === "granted";
  const set = async (want: boolean) => {
    if (!want) return choose("bell", "off");
    if ((await Notification.requestPermission()) !== "granted") return tell(L("This browser does not allow it", "浏览器不允许发通知"), { bad: true });
    choose("bell", "on");
    call("holdback", L("It will look like this", "到时候就像这样"), "first");
  };
  return { able, on, asked: bell !== "", set };
}

/** The newest call since the user looked away. */
export function useCalls(around: Around | null, show: (c: Call) => void): Call | null {
  const { on } = useBell();
  const [newest, set] = useState<Call | null>(null);
  const known = useRef<Set<string> | null>(null);
  useEffect(() => {
    if (!around) return;
    const tag = (c: Call) => `${c.kind} ${c.at} ${c.id}`;
    const before = known.current;
    known.current = new Set([...(before ?? []), ...around.calls.map(tag)]);
    // Whatever was there before the page is no news, and of several tabs one is enough.
    if (!before || !away() || !isLast()) return;
    for (const c of around.calls.filter((c) => !before.has(tag(c)))) {
      set(c);
      if (!on) continue;
      const rest = (c.open ?? 0) - 1;
      const open = c.first && `${say(c.first)}${rest > 0 ? L(`, and ${rest} more`, `，还有 ${rest} 件`) : ""}`;
      call(`${c.name} ${what(c)}`, [c.kind === "asks" ? c.wants : open, c.title].filter(Boolean).join("\n"), tag(c), () => show(c));
    }
  }, [around]);
  useEffect(() => {
    const back = () => {
      if (away()) return;
      set(null);
      for (const note of shown) note.close();
      shown = [];
    };
    addEventListener("focus", back);
    document.addEventListener("visibilitychange", back);
    return () => {
      removeEventListener("focus", back);
      document.removeEventListener("visibilitychange", back);
    };
  }, []);
  return newest;
}
