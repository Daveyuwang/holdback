import { useEffect, useSyncExternalStore } from "react";
import type { Problem } from "./api";
import { Icon } from "./icons";
import { L } from "./words";

/* What the page says after an action: one line at the bottom, read out as well. */
type Note = { text: string; undo?: () => void; bad?: boolean };
let note: Note | null = null;
let timer = 0;
let listen = () => {};

export function tell(text: string, more: Omit<Note, "text"> = {}) {
  clearTimeout(timer);
  note = { text, ...more };
  timer = window.setTimeout(quiet, more.undo ? 6000 : 4200);
  listen();
}

function quiet() {
  note = null;
  listen();
}

const subscribe = (f: () => void) => {
  listen = f;
  return () => {
    listen = () => {};
  };
};

export function Notes() {
  const now = useSyncExternalStore(subscribe, () => note);
  const undo = now?.undo;
  return (
    <>
      <div className="sr" role="status" aria-live="polite">
        {now?.text}
      </div>
      {now && (
        <div className="toast">
          <Icon name={now.bad ? "cross" : "check"} />
          <span>{now.text}</span>
          {undo && (
            <button
              onClick={() => {
                quiet();
                undo();
              }}
            >
              {L("Undo", "撤销")}
            </button>
          )}
        </div>
      )}
    </>
  );
}

let jumped = false;
/** After a jump, the keyboard and the screen reader go on at the heading of the page, as soon as it is there. */
export const jump = () => {
  jumped = true;
};
export const land = (heading: HTMLElement | null) => {
  if (!heading || !jumped) return;
  jumped = false;
  heading.focus({ preventScroll: true });
};

/** Instead of what was asked for: why it is not there, and the command that helps when there is one. */
export function Trouble({ problem }: { problem: Problem }) {
  const title = { key: L("Open holdback again", "请重新打开 holdback"), gone: L("holdback isn't running", "holdback 没在运行"), refused: L("Can't read this session", "读不出这个会话") }[problem.kind];
  return (
    <div className="page">
      <h1 className="plain" tabIndex={-1}>
        {title}
      </h1>
      {problem.kind === "refused" ? (
        <p className="muted">{problem.text}</p>
      ) : (
        <p>
          <code className="cmd">holdback</code>
        </p>
      )}
    </div>
  );
}

/** Puts `text` on the clipboard. Browsers without the clipboard API copy a selection. */
export async function copy(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    const area = document.createElement("textarea");
    area.value = text;
    document.body.append(area);
    area.select();
    const done = document.execCommand("copy");
    area.remove();
    return done;
  }
}

/** The explanation of whatever carries `data-tip`, on hover and on keyboard focus. */
export function Tips() {
  useEffect(() => {
    const box = document.createElement("div");
    box.className = "tip";
    box.setAttribute("role", "tooltip");
    document.body.append(box);
    let wait = 0;
    const hide = () => {
      clearTimeout(wait);
      box.className = "tip";
    };
    const show = (e: Event, ms: number) => {
      hide();
      const at = (e.target as Element).closest?.<HTMLElement>("[data-tip]");
      if (!at) return;
      wait = window.setTimeout(() => {
        if (!at.isConnected || !at.dataset.tip) return;
        box.textContent = at.dataset.tip;
        const q = at.getBoundingClientRect();
        const w = box.offsetWidth;
        const x = at.matches(".go") ? q.right - w / 2 - 20 : q.left + q.width / 2;
        box.style.left = `${Math.max(8, Math.min(innerWidth - w - 8, x - w / 2))}px`;
        box.style.top = `${q.top > 60 ? q.top - box.offsetHeight - 8 : q.bottom + 8}px`;
        box.className = "tip on";
      }, ms);
    };
    const over = (e: PointerEvent) => e.pointerType !== "touch" && show(e, 260);
    const focus = (e: FocusEvent) => (e.target as Element).matches(":focus-visible") && show(e, 0);
    const key = (e: KeyboardEvent) => e.key === "Escape" && hide();
    document.addEventListener("pointerover", over);
    document.addEventListener("pointerdown", hide);
    document.addEventListener("focusin", focus);
    document.addEventListener("focusout", hide);
    document.addEventListener("keydown", key);
    return () => {
      box.remove();
      document.removeEventListener("pointerover", over);
      document.removeEventListener("pointerdown", hide);
      document.removeEventListener("focusin", focus);
      document.removeEventListener("focusout", hide);
      document.removeEventListener("keydown", key);
    };
  }, []);
  return null;
}
