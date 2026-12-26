import { useEffect, useRef, useState } from "react";
import { type Problem, act, get, useFeed } from "./api";
import { useBell } from "./bell";
import { Board } from "./board";
import { Dock, going, named } from "./dock";
import { Files } from "./files";
import { Icon } from "./icons";
import type { Deeds } from "./items";
import { leave, still, useChange, useNew } from "./motion";
import { Trouble, Wait, copy, land, tell } from "./notes";
import { Foot, Tape } from "./picture";
import type { Item, Lines, Session } from "./types";
import { L, clock, say, span, when } from "./words";

/** An idle agent takes a message at once. One that is still there after this long will not. */
const TAKES = 5_000;

type Sent = { id?: string; queued?: boolean; unconfirmed?: boolean; unsent?: "secret" | "away" | "empty" };

// Both the draft and any pending queue command belong to the session, even when the user looks elsewhere.
export type Draft = { text?: string; queued?: string };
const queuing = new Set<string>();

function flash(e: Element | null | undefined) {
  if (!e) return;
  e.classList.remove("flash");
  void (e as HTMLElement).offsetWidth;
  e.classList.add("flash");
}

/** Words that the record does not bear out. The pen draws over them when that is new here, and wipes off once it is settled.
 * They are a button that breaks over lines as text does, which a <button> cannot. */
function Mark({ item, dash, find, drawn, children }: { item?: Item; dash: boolean; find: () => void; drawn: boolean; children: string }) {
  const [pen] = useState(drawn ? " pen" : "");
  return item ? (
    <a
      role="button"
      tabIndex={0}
      className={`mark${dash ? " dash" : ""}${pen}`}
      data-tip={say(item.why)}
      onClick={find}
      onKeyDown={(e) => {
        if (e.key !== "Enter" && e.key !== " ") return;
        e.preventDefault();
        find();
      }}
    >
      {children}
    </a>
  ) : (
    <span className="was">{children}</span>
  );
}

/** What the agent said. Words that were marked here are told apart for as long as it stands, so that the yellow can go. */
function Told({ s, item }: { s: Session; item?: Item }) {
  const now = { said: s.said.length ? s.said : [[s.title, false] as const], dash: s.partial, marked: !!item };
  const text = now.said.map(([words]) => words).join("");
  const last = useRef({ text, ...now });
  if (item || last.current.text !== text) last.current = { text, ...now };
  const { said, dash, marked } = last.current;
  const h1 = useChange<HTMLHeadingElement>(text, { opacity: [0, 1], translate: ["0 8px", "0 0"] });
  const drawn = useNew() !== " new";
  const find = () => {
    const e = document.querySelector<HTMLElement>(`[data-open="${CSS.escape(item!.key)}"]`);
    e?.scrollIntoView({ block: "nearest" });
    flash(e?.closest(".hole, .tag") ?? e);
    e?.focus();
  };
  return (
    <h1
      tabIndex={-1}
      ref={(e) => {
        h1.current = e;
        land(e);
      }}
    >
      {said.map(([words, open], i) =>
        open && (item || (marked && !dash)) ? (
          <Mark key={i} item={item} dash={dash} find={find} drawn={drawn}>
            {words}
          </Mark>
        ) : (
          words
        ),
      )}
    </h1>
  );
}

/** Where the page of a session comes from. */
export const page = (id: string) => `/api/session?session=${encodeURIComponent(id)}`;

export function SessionPage({ id, board, draft, edit, guard, showKept, changed }: { id: string; board: boolean; draft?: Draft; edit: (change: (old?: Draft) => Draft | undefined) => void; guard: boolean | "next" | null; showKept: () => void; changed: () => void }) {
  const [view, setView] = useState<"" | "board" | "steps">(board ? "board" : "");
  const url = `${page(id)}${view && `&view=${view}`}`;
  const { data, problem, refresh } = useFeed<Session>(url, "one");
  // Changing the view asks anew. Until the answer is here, the old picture stays.
  const last = useRef<Session | null>(null);
  if (data) last.current = data;
  const s = data ?? last.current;
  const [block, setBlock] = useState<number | null>(null);
  const [more, setMore] = useState(false);
  const [opened, setOpened] = useState<Record<string, boolean>>({});
  const [sheet, setSheet] = useState<string | null>(null);
  const bell = useBell();
  const waiting = useRef<{ id: string; text: string; at: number } | null>(null);
  const setDraft = (text?: string) => edit(() => ({ text }));
  const restore = (text: string) => edit((old) => (old?.text ? old : { text }));
  const lost = useRef<string | null>(null);

  // Where the user last looked: noted when they leave, shown as it was when they came.
  const seen = useRef<[number, number] | null | undefined>(undefined);
  if (s?.board && seen.current === undefined) seen.current = s.board.seen;
  useEffect(() => {
    let away = false;
    const leave = () => {
      if (!away) void act("look", id).catch(() => {});
      away = true;
    };
    const turn = () => {
      if (document.hidden) return leave();
      away = false;
      seen.current = undefined;
    };
    document.addEventListener("visibilitychange", turn);
    addEventListener("pagehide", leave);
    return () => {
      document.removeEventListener("visibilitychange", turn);
      removeEventListener("pagehide", leave);
      leave();
    };
  }, [id]);

  const hurry = async () => {
    await refresh();
    changed();
  };
  const failed = (e: unknown) => tell((e as Problem).kind === "gone" ? L("holdback isn't running", "holdback 没在运行") : (e as Problem).text, { bad: true });
  const hand = async (text: string, note: string, bad = false) => {
    const done = await copy(text);
    setSheet(done ? null : text);
    tell(done ? note : L("Copy it from here", "请从这里复制"), { bad: bad || !done });
  };
  const missed = (text: string) => {
    restore(text);
    void hand(text, L("Not delivered. Copied instead", "没送到，已复制"), true);
  };

  // An idle agent that does not take a message within a few seconds will not. Then the text comes back.
  const check = () => {
    const mine = waiting.current;
    const now = last.current;
    if (!mine || !now) return;
    if (!now.waiting.includes(mine.id)) waiting.current = null;
    else if (!now.running && Date.now() >= mine.at + TAKES) {
      waiting.current = null;
      act<{ back: boolean }>("withdraw", id, { message: mine.id }).then((r) => void (r.back && missed(mine.text), hurry()), failed);
    }
  };
  useEffect(() => {
    check();
    if (s?.lost && lost.current !== s.lost) missed(s.lost);
    lost.current = s?.lost ?? null;
  }, [s]);

  if (!s) return problem ? <Trouble problem={problem} /> : <Wait />;
  const open = s.open.filter((i) => !i.off);
  const lang = (t: { en: string; zh: string }) => (s.chinese ? t.zh : t.en);
  const canSend = (s.reach === "send" || s.reach === "queue") && !problem;
  // Keep Enter from queuing the same automatic request again before the next turn or a change in the list.
  const request = `${s.turns.length}:${s.request.en}`;
  const goneSeen = s.board && { ...s.board, seen: seen.current ?? null };

  const send = async (text: string, items: Item[], whole: boolean) => {
    if (queuing.has(id)) return;
    if (!canSend) return void hand(text, L("Copied", "已复制"));
    if (s.reach === "queue") queuing.add(id);
    const unconfirmed = () => {
      restore(text);
      tell(L("Check the Codex queue before retrying", "入队结果未知，请先查看 Codex 队列"), { bad: true });
    };
    try {
      const r = await act<Sent>("send", id, { text, items: items.map((i) => i.key) });
      if (r.queued) {
        if (whole) edit((old) => (old === draft ? { queued: request } : old));
        tell(L("Queued in Codex", "已加入 Codex 队列"));
      } else if (r.unconfirmed || (s.reach === "queue" && !r.unsent)) unconfirmed();
      else if (r.id) {
        waiting.current = { id: r.id, text, at: Date.now() };
        setTimeout(() => void refresh().then(check), TAKES + 100);
        if (whole) {
          leave(document.querySelector<HTMLElement>(".mirror > span"), "sent");
          edit((old) => (old === draft ? undefined : old));
        }
        // Now the user may turn to something else. Whoever answered once is not asked again.
        tell(L("Sent", "已送出"), bell.able && !bell.asked ? { more: [L("Tell me when it stops", "停下时叫我"), () => void bell.set(true)] } : {});
      } else if (r.unsent === "secret") tell(L("Not sent. There is a key or password in it", "没有送出，里面有密钥或密码"), { bad: true });
      else if (r.unsent === "away") missed(text);
      else if (r.unsent === "empty") tell(L("Enter 1 to 20,000 characters", "请输入 1 到 20,000 个字符"), { bad: true });
      if (s.reach !== "queue") await hurry();
    } catch (e) {
      const kind = (e as Problem).kind;
      if (!kind || kind === "gone") {
        if (s.reach === "queue") unconfirmed();
        else missed(text);
        void refresh();
      } else failed(e);
    } finally {
      queuing.delete(id);
    }
  };
  const run = (what: string, more: object, after?: () => void) => act(what, id, more).then(async () => (await hurry(), after?.()), failed);
  const deeds: Deeds = {
    send: (item) => {
      const text = lang(item.say);
      void send(text.charAt(0).toUpperCase() + text.slice(1), [item], false);
    },
    dismiss: (item, off) => {
      const back = () => void run("reopen", { item: item.id });
      if (off) void run("accept", { item: item.id }, () => tell(L("Dismissed", "已忽略"), { more: [L("Undo", "撤销"), back] }));
      else back();
    },
    answer: (item, test) => void run("answer", { command: item.name.en, test }, () => tell(L("Remembered", "已记住"), { more: [L("Undo", "撤销"), () => void run("unanswer", {})] })),
    show: (path) => {
      setOpened((o) => ({ ...o, [path]: true }));
      requestAnimationFrame(() => {
        const e = document.getElementById(`f-${path}`);
        e?.scrollIntoView({ block: "nearest", behavior: still() ? "auto" : "smooth" });
        flash(e);
        e?.querySelector<HTMLElement>("button.path")?.focus({ preventScroll: true });
      });
    },
  };
  const stop = () => void act<Sent>("stop", id).then((r) => (r.unsent ? tell(L("Couldn't stop it from here", "没能从这里停下"), { bad: true }) : tell(L("It stops after this step", "这一步做完就停")), hurry()), failed);
  const time = s.asking ? clock(s.asking) : !s.ended ? "" : s.long && s.started ? span(s.ended - s.started) : when(s.ended);
  const any = s.files.length > 0 || s.checks.length > 0;
  const foot = <Foot p={s} n={s.kept_n} guard={guard} open={showKept} />;

  return (
    <div className="page">
      <div className="who">
        <span>
          {s.running && <i className="pulse" />}
          {s.who}
          <time>{time}</time>
          {problem && <b className="off">{L("Not connected", "连接断开")}</b>}
        </span>
        {s.stops && canSend && (
          <button className="btn icon" aria-label={L("Stop", "停下")} data-tip={L("Stop", "停下")} onClick={stop}>
            <Icon name="stop" />
          </button>
        )}
        {any && (
          <button
            className="btn icon"
            aria-pressed={s.far}
            aria-label={s.far ? L("Step by step", "逐步看") : L("As a board", "看板")}
            data-tip={s.far ? L("Step by step", "逐步看") : L("As a board", "看板")}
            onClick={() => {
              setBlock(null);
              setView(s.far ? "steps" : "board");
            }}
          >
            <Icon name={s.far ? "near" : "far"} />
          </button>
        )}
        {s.files.length > 0 && !going(s) && !s.asking && (
          <button className="btn" onClick={() => void hand(say(s.pr), L("Copied", "已复制"))}>
            <Icon name="copy" />
            PR
          </button>
        )}
      </div>
      <Told s={s} item={open.find((i) => i.key === s.claim)} />
      {sheet && (
        <div className="sheet">
          <textarea readOnly aria-label={L("Copy this", "请手动复制")} value={sheet} ref={(e) => e?.select()} />
        </div>
      )}
      {!any && !open.length ? (
        <p className="muted">{L("No code changed", "没有改代码")}</p>
      ) : goneSeen ? (
        <Board s={s} board={goneSeen} deeds={deeds} block={block} setBlock={setBlock} foot={foot} follow={() => write(s.chinese ? "用 holdback board --track 在看板上加一行：" : "Use holdback board --track to add to the board: ")} />
      ) : (
        <Tape p={s} open={s.open} deeds={deeds} foot={foot} busy={s.busy} more={more} setMore={setMore} />
      )}
      <Files files={s.files} open={s.open} deeds={deeds} more={more} setMore={s.board && setMore} opened={opened} setOpened={(path, on) => setOpened((o) => ({ ...o, [path]: on }))} read={(path) => get<Lines>(`/api/file?session=${encodeURIComponent(id)}&path=${encodeURIComponent(path)}`)} />
      <Dock s={s} open={s.open} draft={draft?.text} queued={draft?.queued === request} setDraft={setDraft} canSend={canSend} send={(text) => void send(text, named(s.open, text, s.chinese), true)} />
    </div>
  );

  function write(text: string) {
    setDraft(text);
    requestAnimationFrame(() => {
      const box = document.querySelector<HTMLTextAreaElement>("#say");
      box?.focus();
      box?.setSelectionRange(text.length, text.length);
    });
  }
}
