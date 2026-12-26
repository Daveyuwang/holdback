/** What the workbench answers. Rust decides everything here, positions included. The page only draws it. */
export type Both = { en: string; zh: string };

export type Kind = "fail" | "stuck" | "hole" | "none" | "ask" | "step" | "line" | "unsaid" | "weaker" | "dropped" | "fewer" | "locked";

/** One thing that is still open. `say` is the request that goes to the agent, `name` the part of it that is marked. */
export type Item = {
  id: string;
  key: string;
  kind: Kind;
  name: Both;
  say: Both;
  why: Both;
  lane: string | null;
  file: string | null;
  lines: number[];
  n: number;
  off: boolean;
  busy: boolean;
};

export type Result = "pass" | "fail" | "ask";

export type Check = {
  key: string;
  name: string;
  dir: string;
  runs: [x: number, result: Result, part: boolean, label: string, tests: number | null][];
  segs: [from: number, to: number, state: string][];
  state: string;
  from: number;
  /** The file whose change made the last result old. */
  cause: string | null;
};

/** A line of a change. `ran` tells whether a test reached it, `mark` which characters are what is open. */
export type Line = [kind: string, n: number, text: string, ran: 0 | 1 | null, mark: [from: number, to: number] | null];
export type Lines = { lines: Line[]; more: boolean };

export type File = { path: string; dir: string; name: string; ticks: number[]; plus: number; minus: number; same: boolean; rows: Lines | null };

/** The picture: time runs from 0 to 1. */
export type Picture = {
  dense: boolean;
  checks: Check[];
  files: File[];
  turns: [x: number, text: string, fromHere: boolean, waiting: boolean][];
  commits: [x: number, message: string][];
  gaps: [from: number, to: number, steps: number][];
  kept: [x: number, source: string][];
  agents: [from: number, to: number, what: string, atWork: boolean][];
};

export type Job = { k: number; a: number; b: number; from: number; to: number; state: "pass" | "wait" | "plain" | "now"; empty: boolean };
export type Row = { text: string; number: number | null; state: "done" | "now" | "later"; fold: number; jobs: Job[]; bad: [x: number, label: string][]; item: string | null; from: number | null };
export type Series = { label: Both; cmd: string; points: [x: number, value: number][]; goal: number | null; item: string | null };
export type Board = { rows: Row[]; numbers: Series[]; clock: [time: number, x: number][]; seen: [x: number, time: number] | null };

export type Session = Picture & {
  id: string;
  harness: string;
  who: string;
  title: string;
  /** The session is in Chinese, so what is sent to it is too. */
  chinese: boolean;
  started: number | null;
  ended: number | null;
  running: boolean;
  /** The session's own agent is at work, and can be told to stop. */
  stops: boolean;
  /** Since when it waits for the user's answer. */
  asking: number | null;
  /** What it asks about: a command, a file or a question. */
  wants: string | null;
  busy: string | null;
  reach: "send" | "queue" | "copy";
  /** Part of the record could not be read. */
  partial: boolean;
  said: [text: string, marked: boolean][];
  claim: string | null;
  long: boolean;
  far: boolean;
  open: Item[];
  request: Both;
  next: string[];
  kept_n: number;
  pr: Both;
  board?: Board;
  /** A message that the agent took and never answered. */
  lost: string | null;
  /** Messages that wait for the agent. */
  waiting: string[];
};

/** One block of the board, opened. */
export type Part = Picture & { title: string; from: number; to: number };

/** `tree` is the worktree, when it is not the main one. */
export type Listed = { id: string; who: string; title: string; tree: string | null; at: number; running: boolean; long: boolean; asking: number | null; open: number; mini: [state: string, width: number][] };
/** `example` marks the made-up project. `guarded` tells whether holdback covers any client, `null` when there is none. */
export type List = { repo: string; name: string; version: string; example: boolean; guarded: boolean | null; sessions: Listed[] };

/** Another project of this computer. `open` is `null` until its sessions are judged. */
export type Project = { repo: string; name: string; open: number | null; asks: number; running: number };
/** A session that calls for the user: it asks something, or it stopped a moment ago. */
export type Call = { id: string; repo: string; name: string; title: string; kind: "asks" | "done"; at: number; wants: string | null; open: number | null; first: Both | null };
export type Around = { projects: Project[]; calls: Call[] };

/** One value that stayed here, without the value. `size` is its length, `null` when it is not known any more. */
export type Held = { id: string; kind: "secret" | "contact" | "names"; from: string; size: number | null; through: boolean; listed: boolean };

/** The switches of the protection. `fetch` is the size of the model while it is still to be downloaded. */
export type Guard = {
  clients: { id: string; name: string; file: string | null; on: boolean; able: boolean }[];
  kinds: { contact: boolean; names: boolean };
  fetch: string | null;
  values?: Held[];
};

declare module "react" {
  interface CSSProperties {
    [name: `--${string}`]: string | number | undefined;
  }
}
