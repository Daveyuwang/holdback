// Records `holdback demo` for the start page of the documentation: node website/demo.mjs OUT
// Whatever a visitor can ask for there is asked of the real program once, and each answer that the page would get is
// kept, together with the page itself. demo.js plays them. HOLDBACK=PATH records another program than the one in
// rust/holdback/target/release.
import { mkdirSync, writeFileSync } from "node:fs";
import { cpus } from "node:os";
import { join, resolve } from "node:path";
import { sleep } from "../web/oversight/tests/chrome.mjs";
import { workbench } from "../web/oversight/tests/workbench.mjs";

/** The sessions whose agent listens. */
const AGENTS = ["11110000", "22220000", "33330000", "44440000", "88880000"];
/** What the agent of the long task goes on with when nobody asks for anything. */
const GOES_ON = "npm run test:load";
/** How many programs run at a time. */
const AT_ONCE = Math.max(3, cpus().length - 2);
/** An answer that stays the same for QUIET ms is the last one. One that follows within SAME ms belongs to the same step. */
const [QUIET, SAME] = [250, 14];

const q = encodeURIComponent;
const short = (id) => id.match(/(\d{8})-0000-/)[1];
const name = (path) => path.split("/").at(-1);
const capital = (text) => text.charAt(0).toUpperCase() + text.slice(1);

/** What a visitor can do about a session at rest: ask for everything, or for one thing after the other. */
function deeds(s, past) {
  const open = s.open.filter((i) => i.say.en);
  const say = (items) => items.map((i) => (s.chinese ? i.say.zh : i.say.en)).join(s.chinese ? "，" : ", ");
  const send = (items, next) => ({
    name: [...items.map((i) => i.key).sort(), ...(next ? [`+${next}`] : [])].join("\n"),
    body: { do: "send", items: items.map((i) => i.key), text: capital([say(items), next].filter(Boolean).join(s.chinese ? "，然后" : ", then ")) },
  });
  return [
    ...(open.length > 1 ? [send(open)] : []),
    ...open.map((item) => send([item])),
    ...(s.next.length === 1 && !s.running && !s.asking ? [send(open, s.next[0])] : []),
    ...s.open.filter((i) => i.kind === "ask").flatMap((i) => [true, false].map((test) => ({ name: `answer ${test}`, body: { do: "answer", command: i.name.en, test } }))),
    ...(s.running && !past.length ? [{ name: "stop", body: { do: "stop" } }] : []),
  ].filter((deed) => !past.some((p) => p.name === deed.name));
}

async function record(lang) {
  const answers = {};
  let zero = null;

  /** Starts `holdback demo`. Its answers name no folder of this computer, and all programs seem to start at the same second. */
  async function start() {
    const bench = await workbench({ lang, pace: 60 });
    const { repo, session } = await bench.ask("/api/do", { do: "example", session: "", lang });
    const list = (at) => bench.ask(`/api/sessions?repo=${q(at)}`);
    const repos = [repo, ...(await bench.ask(`/api/projects?repo=${q(repo)}`)).projects.map((p) => p.repo)];
    const all = (await Promise.all(repos.map(async (at) => (await list(at)).sessions.map((s) => [short(s.id), s.id, at])))).flat();
    const [ids, home] = [1, 2].map((i) => Object.fromEntries(all.map((s) => [s[0], s[i]])));
    const { started } = await bench.ask(`/api/session?session=${q(session)}`);
    zero ??= { now: Date.now(), started };
    const neat = (answer) => {
      let text = JSON.stringify(answer);
      for (const at of repos) text = text.replaceAll(at, `/${lang}/${name(at)}`);
      for (const [id, path] of Object.entries(ids)) text = text.replaceAll(path, `/${lang}/${id}`);
      if (text.includes("holdback-page")) throw new Error(`this names a folder of this computer: ${text.slice(0, 200)}`);
      return text.replace(/\b1[7-9]\d{8}\b/g, (t) => +t - started + zero.started);
    };
    return {
      ids,
      stop: bench.stop,
      page: async () => (await fetch(new URL("/", bench.url))).text(),
      act: (id, body) => bench.ask("/api/do", { ...body, session: ids[id] }),
      see: (id, more = "") => bench.ask(`/api/session?session=${q(ids[id])}${more}`),
      file: (id, path) => bench.ask(`/api/file?session=${q(ids[id])}&path=${q(path)}`),
      row: async (id) => (await list(home[id])).sessions.find((s) => s.id === ids[id]),
      lists: async () => Object.fromEntries(await Promise.all(repos.map(async (at) => [name(at), JSON.parse(neat(await list(at)))]))),
      kept: (id) => bench.ask(`/api/kept?repo=${q(home[id] ?? repo)}${id ? `&session=${q(ids[id])}` : ""}`),
      value: async (id, item) => (await bench.ask(`/api/value?session=${q(ids[id])}&item=${q(item)}`)).value,
      /** Keeps an answer about a session once, and gives its number. */
      keep: (id, answer) => {
        const [mine, text] = [(answers[id] ??= new Map()), neat(answer)];
        if (!mine.has(text)) mine.set(text, mine.size);
        return mine.get(text);
      },
    };
  }

  /** All that the page may ask about a session at rest. */
  async function look(b, id) {
    const s = await b.see(id);
    const node = { one: b.keep(id, s), row: b.keep(id, await b.row(id)), more: {}, go: {} };
    const see = async (more) => {
      const far = await b.see(id, more);
      node.more[more] = b.keep(id, far);
      return far;
    };
    if (s.checks.length || s.files.length) {
      await see("&view=steps");
      const { board } = await see("&view=board");
      for (const { k, empty } of board?.rows.flatMap((r) => r.jobs) ?? []) if (!empty) await see(`&view=board&part=${k}`);
    }
    for (const f of s.files) if (!f.rows) node.more[f.path] = b.keep(id, await b.file(id, f.path));
    return { node, s };
  }

  /** Does something, and keeps each answer until the agent has done it and nothing changes any more. */
  async function play(b, id, { body }) {
    const steps = [];
    const { id: message } = await b.act(id, body);
    const from = performance.now() + (message ? QUIET : 0);
    let last = "";
    let busy = true;
    for (let at = from; busy || performance.now() - Math.max(at, from) < QUIET; await sleep(3)) {
      if (performance.now() - from > 60_000) throw new Error(`${id} never comes to an end after ${JSON.stringify(body)}`);
      const s = await b.see(id);
      busy = s.waiting.length > 0 || s.open.some((i) => i.busy) || (s.running && s.busy !== GOES_ON);
      const text = JSON.stringify(s);
      if (text === last) continue;
      if (steps.length > 1 && performance.now() - at < SAME) steps.pop();
      [last, at] = [text, performance.now()];
      steps.push([b.keep(id, s), b.keep(id, await b.row(id))]);
    }
    return { message, text: body.text, steps };
  }

  // One program walks one way through a session. Where the way forks, others take the other ways.
  const roots = {};
  const ways = AGENTS.map((id) => ({ id, past: [] }));
  let [walking, walked] = [0, 0];
  async function walk() {
    while (ways.length || walking) {
      const way = ways.shift();
      if (!way) {
        await sleep(20);
        continue;
      }
      walking++;
      walked++;
      const { id, past } = way;
      const b = await start();
      let node = roots[id];
      for (const deed of past.slice(0, -1)) {
        await play(b, id, deed);
        node = node.go[deed.name].to;
      }
      for (let deed = past.at(-1); ; ) {
        const run = deed && (await play(b, id, deed));
        const { node: here, s } = await look(b, id);
        if (deed) node.go[deed.name] = { ...run, to: here };
        else roots[id] = here;
        node = here;
        const next = deeds(s, past);
        ways.push(...next.slice(1).map((other) => ({ id, past: [...past, other] })));
        if (!next.length) break;
        past.push((deed = next[0]));
      }
      await b.stop();
      walking--;
    }
  }

  const b = await start();
  const page = await b.page();
  const files = { list: { now: zero.now, lists: await b.lists(), guard: await b.kept() } };
  for (const id in b.ids) {
    const guard = await b.kept(id);
    files[id] = { guard, values: {} };
    for (const { id: item } of guard.values) files[id].values[item] = await b.value(id, item);
    if (!AGENTS.includes(id)) roots[id] = (await look(b, id)).node;
  }
  await b.stop();
  await Promise.all(Array.from({ length: AT_ONCE }, walk));
  for (const id in b.ids) Object.assign(files[id], { start: roots[id], answers: [...answers[id].keys()].map((text) => JSON.parse(text)) });
  console.log(`${lang}: ${walked} ways through ${AGENTS.length} sessions`);
  return { files, page };
}

const out = resolve(process.argv[2]);
for (const lang of ["en", "zh"]) {
  const { files, page } = await record(lang);
  mkdirSync(join(out, lang), { recursive: true });
  for (const [name, file] of Object.entries(files)) writeFileSync(join(out, lang, `${name}.json`), JSON.stringify(file));
  writeFileSync(join(out, "index.html"), page);
}
process.exit(0);
