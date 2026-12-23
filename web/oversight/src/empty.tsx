import { Icon } from "./icons";
import { L } from "./words";

const at = (a: number, b?: number) => ({ "--a": a, ...(b !== undefined && { "--b": b }) });
/** The picture that sessions will draw here, without a word: two checks and three files. */
const CHECKS: { runs: [number, "pass" | "fail"][]; segs: [number, number, string][] }[] = [
  { runs: [[0.25, "pass"], [0.83, "pass"]], segs: [[0.25, 0.37, "pass"], [0.37, 0.83, "old"], [0.83, 1, "pass"]] },
  { runs: [[0.6, "fail"], [0.95, "pass"]], segs: [[0.6, 0.72, "fail"], [0.72, 0.95, "old"], [0.95, 1, "pass"]] },
];
const FILES = [[0.03, 0.37], [0.14], [0.49, 0.72]];

/** A repository without sessions. */
export function Empty({ busy, open }: { busy: boolean; open: () => void }) {
  return (
    <div className="page empty">
      <h1 className="plain" tabIndex={-1}>
        {L("No sessions yet", "还没有会话")}
      </h1>
      <section className="tape" aria-hidden="true">
        <ul className="group">
          {CHECKS.map((c, i) => (
            <li key={i} className="lane">
              <span className="name" />
              <div className="track">
                {c.segs.map(([a, b, state]) => (
                  <i key={a} className={`seg ${state}${b === 1 ? " end" : ""}`} style={at(a, b)} />
                ))}
                {c.runs.map(([x, result], k) => (
                  <i key={x} className={`dot ${result}${k ? " last" : ""}`} style={at(x)}>
                    {k > 0 && <Icon name="check" />}
                  </i>
                ))}
              </div>
            </li>
          ))}
        </ul>
        <ul className="group">
          {FILES.map((ticks, i) => (
            <li key={i} className="lane">
              <span className="name" />
              <div className="track">
                {ticks.map((x) => (
                  <i key={x} className="tick" style={at(x)} />
                ))}
              </div>
            </li>
          ))}
        </ul>
      </section>
      <button className="btn main" disabled={busy} onClick={open}>
        {busy && <Icon name="spin" />}
        {L("Open an example", "看示例")}
      </button>
    </div>
  );
}
