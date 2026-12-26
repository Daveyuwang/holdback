import { useId, useRef, useState } from "react";
import { Icon } from "./icons";
import { useLeave } from "./motion";
import type { Item, Session } from "./types";
import { L } from "./words";

const capital = (t: string) => t.charAt(0).toUpperCase() + t.slice(1);
/** "Commit this" in the middle of a sentence. Names and short forms such as PR stay as they are. */
const small = (t: string) => (/^[A-Z][a-z]* /.test(t) ? t.charAt(0).toLowerCase() + t.slice(1) : t);
const escape = (t: string) => t.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

/** The agent works, or it is about to: a message is on its way. */
export const going = (s: Session) => s.running || s.waiting.length > 0;

/** What the text in the box asks about. */
export const named = (open: Item[], text: string, zh: boolean) => open.filter((i) => !i.off && !i.busy && i.say.en && text.includes(zh ? i.name.zh : i.name.en));

function Marked({ text, names }: { text: string; names: string[] }) {
  if (!names.length) return <>{text}</>;
  const cut = new RegExp(`(${[...names].sort((a, b) => b.length - a.length).map(escape).join("|")})`);
  return (
    <>
      {text.split(cut).map((t, i) => (i % 2 ? <mark key={i}>{t}</mark> : t))}
    </>
  );
}

/** What the agent wants to do or to know. Its client takes the answer. */
const Asked = ({ s }: { s: Session }) => (
  <p ref={useLeave<HTMLParagraphElement>()} className="wants">
    {s.wants && <b>{s.wants}</b>}
    <span>{L(`Answer it in ${s.who}`, `在 ${s.who} 里回答`)}</span>
  </p>
);

/** The line that goes back to the session. What stands in it is exactly what is sent. Dark text is ready to go: a request
 * for everything yellow, or what the user wrote. Grey text is the agent's own suggestion, and only Tab takes it. */
export function Dock({ s, open, draft, setDraft, queued, canSend, send }: { s: Session; open: Item[]; draft: string | undefined; setDraft: (text: string | undefined) => void; queued: boolean; canSend: boolean; send: (text: string) => void }) {
  const box = useRef<HTMLTextAreaElement>(null);
  const hint = useId();
  const [hushed, hush] = useState(false);
  // The session's own language, not the page's: this text becomes part of the conversation.
  const auto = s.chinese ? s.request.zh : s.request.en;
  const text = draft ?? (queued ? "" : auto);
  const next = queued || going(s) || s.asking ? [] : s.next;
  const one = !hushed && next.length === 1 ? next[0] : "";
  const ghost = !one ? "" : !text ? capital(one) : text === auto ? (s.chinese ? `，然后${one}` : `, then ${small(one)}`) : "";
  const picks = !text && next.length > 1 ? next : [];
  const name = !canSend ? L("Copy", "复制") : s.reach === "queue" ? L("Queue in Codex", "加入 Codex 队列") : L(`Send to ${s.who}`, `发给 ${s.who}`);

  const write = (t: string) => setDraft(t === auto && t ? undefined : t);
  const put = (t: string) => {
    write(t);
    requestAnimationFrame(() => {
      box.current?.focus({ preventScroll: true });
      box.current?.setSelectionRange(t.length, t.length);
    });
  };
  const go = () => {
    if (text.trim()) send(text.trim());
  };
  const keys = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    // The Enter that ends a word of an input method is not meant for the page.
    if (e.nativeEvent.isComposing || e.keyCode === 229) return;
    const area = e.currentTarget;
    if (ghost && !e.shiftKey && (e.key === "Tab" || (e.key === "ArrowRight" && area.selectionStart === text.length))) {
      e.preventDefault();
      put(text + ghost);
    } else if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      go();
    } else if (e.key === "Escape") {
      if (ghost) hush(true);
      else area.blur();
    }
  };

  return (
    <form
      className="dock"
      onSubmit={(e) => {
        e.preventDefault();
        go();
      }}
    >
      {s.asking && <Asked s={s} />}
      {picks.length > 0 && (
        <div className="picks">
          {picks.map((n) => (
            <button key={n} type="button" className="pick" onClick={() => put(capital(n))}>
              {capital(n)}
            </button>
          ))}
        </div>
      )}
      <div className="next">
        <div className="box">
          <div className="mirror">
            <span aria-hidden="true">
              <Marked text={text} names={open.filter((i) => !i.off && i.say.en).map((i) => (s.chinese ? i.name.zh : i.name.en))} />
              {"\u200b"}
            </span>
            {ghost && (
              <button type="button" className="ghost" tabIndex={-1} aria-hidden="true" onClick={() => put(text + ghost)}>
                {ghost}
                <kbd>Tab</kbd>
              </button>
            )}
          </div>
          <textarea
            id="say"
            ref={box}
            rows={1}
            spellCheck={false}
            autoComplete="off"
            value={text}
            aria-label={L("Next step", "下一步")}
            aria-describedby={ghost ? hint : undefined}
            placeholder={queued ? L("Queued in Codex", "已加入 Codex 队列") : ghost ? "" : going(s) ? L("Add a word", "插一句") : L("Next step", "下一步")}
            onChange={(e) => write(e.target.value)}
            onKeyDown={keys}
          />
        </div>
        {ghost && (
          <span className="sr" id={hint}>
            {L("Suggested", "建议")} {ghost.replace(/^[,，]\s*/, "")}, Tab
          </span>
        )}
        <button className="send" type="submit" disabled={!text.trim()} aria-label={name} data-tip={name}>
          <Icon name={canSend ? "up" : "copy"} />
        </button>
      </div>
    </form>
  );
}
