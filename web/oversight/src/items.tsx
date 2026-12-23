import { useEffect, useRef } from "react";
import { Icon, Spin } from "./icons";
import { useLeave } from "./motion";
import type { Check, Item } from "./types";
import { L, count, say } from "./words";

/** What a click on something open does. The page never runs anything itself. */
export type Deeds = {
  send: (item: Item) => void;
  dismiss: (item: Item, off: boolean) => void;
  answer: (item: Item, test: boolean) => void;
  show: (file: string) => void;
};

/** What the block on a row asks for, in a word or two. */
export function order(item: Item, check?: Check): string {
  if (item.kind === "hole") return check?.state === "part" ? L("Run all", "全部跑一遍") : L("Rerun", "重跑");
  if (item.kind === "fail") return L("Fix it", "修好它");
  if (item.kind === "stuck") return L("Ask why", "问原因");
  if (item.kind === "step") return L("Verify", "验证");
  return L("Run them", "跑一遍");
}

/** What is open about a file, in a word or two. */
export function flaw(item: Item): string {
  switch (item.kind) {
    case "line":
      return item.lines.length > 1 ? L(`${item.lines.length} lines untested`, `${item.lines.length} 行没测到`) : L(`Line ${item.lines[0]} untested`, `第 ${item.lines[0]} 行没测到`);
    case "fewer":
      return L(item.n === 1 ? "1 test fewer" : `${count(item.n)} tests fewer`, `少了 ${count(item.n)} 个测试`);
    case "weaker":
      return L("Weaker test", "测试变松");
    case "dropped":
      return L("Error dropped", "吞掉错误");
    case "locked":
      return L("Locked", "已锁定");
    default:
      return L("Not mentioned", "没提到");
  }
}

/** The two answers to something open in a file: the one that goes to the agent, and the one that lets it stand. */
export function answers(item: Item): [string, string] {
  if (item.kind === "line") return [L("Add a test", "补测试"), L("Skip", "不用测")];
  if (item.kind === "dropped") return [L("Handle it", "处理它"), L("Keep", "保留")];
  if (item.kind === "fewer" || item.kind === "weaker") return [L("Restore", "恢复"), L("Keep", "保留")];
  return [L("Change it back", "改回去"), L("Keep", "保留")];
}

/** When the button that was used is gone, the one that took its place gets the keyboard. */
export function useTurn(off: boolean) {
  const place = useRef<HTMLButtonElement>(null);
  const was = useRef(off);
  useEffect(() => {
    if (was.current !== off && document.activeElement === document.body) place.current?.focus({ preventScroll: true });
    was.current = off;
  }, [off]);
  return place;
}

/** A yellow block: what is missing is the button that asks for it, with the way out beside it. */
export function Block({ item, label, deeds, from, last = 0 }: { item: Item; label: string; deeds: Deeds; from?: number; last?: number }) {
  const tail = from === undefined;
  const place = useTurn(item.off);
  const ref = useLeave<HTMLDivElement>();
  return (
    <div ref={ref} className={`hole${tail ? " tail" : ""}${item.off ? " set" : ""}`} style={tail ? undefined : { "--a": from, "--c": last }}>
      <button
        className="go"
        ref={place}
        data-open={item.off ? undefined : item.key}
        data-tip={item.off ? undefined : say(item.why)}
        disabled={item.busy && !item.off}
        onClick={() => (item.off ? deeds.dismiss(item, false) : deeds.send(item))}
      >
        {!item.off && (item.busy ? <Spin /> : <Icon name="up" />)}
        {item.off ? L("Dismissed", "已忽略") : label}
        {item.off && <Icon name="undo" />}
      </button>
      {!item.off && !item.busy && (
        <button className="skip" aria-label={`${L("Fine as it is", "没关系")}: ${say(item.name)}`} data-tip={L("Fine as it is", "没关系")} onClick={() => deeds.dismiss(item, true)}>
          <Icon name="check" />
        </button>
      )}
    </div>
  );
}

/** What is open about a file, on its row. It leads to the lines. */
export function Tag({ item, deeds }: { item: Item; deeds: Deeds }) {
  const ref = useLeave<HTMLButtonElement>();
  return (
    <button ref={ref} className="tag" data-open={item.key} data-tip={say(item.why)} onClick={() => deeds.show(item.file!)}>
      {item.busy && <Spin />}
      {flaw(item)}
    </button>
  );
}

/** A command holdback does not know. */
export function Asked({ item, deeds }: { item: Item; deeds: Deeds }) {
  const ref = useLeave<HTMLSpanElement>();
  return (
    <span ref={ref} className="state">
      <span className="tag" data-tip={say(item.why)}>
        {L("Runs tests?", "是测试？")}
        <button data-open={item.key} aria-label={L("Yes", "是")} onClick={() => deeds.answer(item, true)}>
          <Icon name="check" />
        </button>
        <button aria-label={L("No", "不是")} onClick={() => deeds.answer(item, false)}>
          <Icon name="cross" />
        </button>
      </span>
    </span>
  );
}
