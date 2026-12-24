import { useRef, useState } from "react";
import { type Problem, act, get, useFeed } from "./api";
import { Icon, Spin } from "./icons";
import { Trouble, Wait, land, tell } from "./notes";
import type { Guard, Held } from "./types";
import { L } from "./words";

/** This many values are shown at first. */
const SHOWN = 8;
/** A covered value longer than this many letters is drawn no longer. */
const WIDEST = 30;

const KIND: Record<Held["kind"], () => string> = {
  secret: () => L("Passwords, keys", "密码、密钥"),
  contact: () => L("Emails, phones", "邮箱、电话"),
  names: () => L("Names, addresses", "姓名、地址"),
};

const Switch = ({ on, name, busy, flip }: { on: boolean; name: string; busy?: boolean; flip: () => void }) => <button className="switch" role="switch" aria-checked={on} aria-label={name} disabled={busy} onClick={flip} />;

/** A covered value. It is fetched when the user presses, and forgotten when they let go. */
function Covered({ session, value }: { session: string; value: Held }) {
  const [shown, show] = useState<string | null>(null);
  const held = useRef(0);
  const width = { "--n": Math.min(value.size ?? 8, WIDEST) };
  if (value.size === null) return <span className="held" style={width} />;
  const press = () => {
    if (held.current) return;
    const mine = (held.current = Date.now());
    get<{ value: string }>(`/api/value?session=${encodeURIComponent(session)}&item=${encodeURIComponent(value.id)}`).then(
      (r) => held.current === mine && show(r.value),
      () => {},
    );
  };
  const release = () => {
    held.current = 0;
    show(null);
  };
  const hint = L("Hold to look", "按住看原值");
  return (
    <button
      className={`held${shown === null ? "" : " peek"}`}
      style={width}
      aria-label={hint}
      data-tip={hint}
      onPointerDown={press}
      onPointerUp={release}
      onPointerLeave={release}
      onPointerCancel={release}
      onContextMenu={(e) => e.preventDefault()}
      onKeyDown={(e) => {
        if (e.key !== " " && e.key !== "Enter") return;
        e.preventDefault();
        press();
      }}
      onKeyUp={release}
      onBlur={release}
    >
      <span>{shown}</span>
    </button>
  );
}

/** A wall: this computer on the left, the agent on the right. What the user lets through crosses it as a yellow line. */
function Wall({ session, values, through }: { session: string; values: Held[]; through: (v: Held, on: boolean) => void }) {
  const [all, setAll] = useState(false);
  const list = all ? values : values.slice(0, SHOWN);
  return (
    <div className="wall">
      <div className="r top">
        <span />
        <div>
          <Icon name="laptop" />
          {L("This computer", "本机")}
        </div>
        <span />
        <div>
          <Icon name="cloud" />
          agent
        </div>
        <span />
      </div>
      {list.map((v) => (
        <div className="r" key={v.id}>
          <code title={v.from}>{v.from || KIND[v.kind]()}</code>
          <div className={`wire${v.through ? " go2" : ""}`}>
            <Covered session={session} value={v} />
          </div>
          <span />
          <div>{v.through ? <div className="past2" style={{ "--n": Math.min(v.size ?? 8, WIDEST) }} role="img" aria-label={L("the real value", "原值")} /> : <code>{v.id}</code>}</div>
          {v.listed ? <Icon name="lock" /> : v.size === null ? <span /> : <Switch on={!v.through} name={`${v.from || KIND[v.kind]()} ${v.id}`} flip={() => through(v, !v.through)} />}
        </div>
      ))}
      {values.length > list.length && (
        <button className="btn sm rest" onClick={() => setAll(true)}>
          {L(`${values.length - list.length} more`, `另外 ${values.length - list.length} 个`)}
        </button>
      )}
    </div>
  );
}

/** Where that page comes from. */
export const guards = (repo: string, session: string) => `/api/kept?repo=${encodeURIComponent(repo)}${session && `&session=${encodeURIComponent(session)}`}`;

/** What stayed on this computer in a session, and the switches of the protection. */
export function HeldPage({ session, repo, changed }: { session: string; repo: string; changed: (on: boolean) => void }) {
  const { data, problem, refresh } = useFeed<Guard>(guards(repo, session), 60_000);
  const last = useRef<Guard | null>(null);
  if (data) last.current = data;
  const [busy, setBusy] = useState("");
  const g = data ?? last.current;
  if (!g) return problem ? <Trouble problem={problem} /> : <Wait />;

  const failed = (e: unknown) => tell((e as Problem).kind === "gone" ? L("holdback isn't running", "holdback 没在运行") : (e as Problem).text, { bad: true });
  const change = async (what: string, more: object, then?: (r: { note?: string | null }) => void) => {
    setBusy(what + JSON.stringify(more));
    try {
      const r = await act<{ note?: string | null }>(what, session, { repo, ...more });
      await refresh();
      then?.(r);
    } catch (e) {
      failed(e);
    }
    setBusy("");
  };
  const through = (v: Held, on: boolean) => void change("let", { item: v.id, on }, () => tell(on ? L("The agent may see it now", "agent 现在能看到它了") : L("Kept here again", "重新留在本机"), { more: [L("Undo", "撤销"), () => through(v, !on)] }));

  return (
    <div className="page">
      <h1 className="plain" tabIndex={-1} ref={land}>
        {L("Kept on this computer", "留在本机")}
      </h1>
      {session && g.values && g.values.length > 0 && <Wall session={session} values={g.values} through={through} />}
      <div className="sets">
        {g.clients.length > 0 && (
          <section aria-label="agent">
            {g.clients.map((c) => (
              <div key={c.id} className="set">
                <div>
                  {c.name}
                  {c.file && (
                    <small>
                      {c.file}
                      {g.fetch && !c.on && c.able && <>&ensp;{g.fetch}</>}
                    </small>
                  )}
                </div>
                {c.able ? (
                  busy.startsWith("switch") && busy.includes(`"${c.id}"`) ? (
                    <Spin />
                  ) : (
                    <Switch
                      on={c.on}
                      name={c.name}
                      busy={busy.startsWith("switch")}
                      flip={() =>
                        void change("switch", { client: c.id, on: !c.on }, (r) => {
                          if (r.note) tell(r.note, { bad: true });
                          else tell(c.on ? L("Off from the next session", "下个会话起关闭") : L("On from the next session", "下个会话起生效"));
                          changed(!c.on);
                        })
                      }
                    />
                  )
                ) : (
                  <span className="state">{L("API key only", "仅支持 API key")}</span>
                )}
              </div>
            ))}
          </section>
        )}
        <section aria-label={L("What to keep", "留下什么")}>
          <div className="set">
            <div>{KIND.secret()}</div>
            <Icon name="lock" />
          </div>
          {(["contact", "names"] as const).map((k) => (
            <div key={k} className="set">
              <div>{KIND[k]()}</div>
              <Switch on={g.kinds[k]} name={KIND[k]()} busy={busy.startsWith("kind")} flip={() => void change("kind", { kind: k, on: !g.kinds[k] })} />
            </div>
          ))}
        </section>
      </div>
    </div>
  );
}
