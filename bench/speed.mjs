// How fast and how light the workbench is, on made-up sessions: 25 in one repository, one of them with 29 MB, an agent
// at work in it, and 42 subagents with 24 MB more, beside two other projects and 1,000 records of scripts. The real
// program and the real page in Chrome, no model and nothing of the user's.
//
//   node bench/speed.mjs                               this build
//   node bench/speed.mjs --bin OLD --bin NEW           two programs side by side
//   node bench/speed.mjs --check                       fail when a limit below is passed
//
// Times depend on the computer, so their limits are wide. The counts do not: what is asked of git and how much the
// page moves are the same everywhere. With two programs the last one must also keep up with the first, and on a slow
// computer a limit gives way to what the first one needs.
import { execFileSync, spawn } from "node:child_process";
import { appendFileSync, chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, statSync, utimesSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { basename, delimiter, dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { gzipSync } from "node:zlib";
import { browser, sleep } from "../web/oversight/tests/chrome.mjs";
import { visit, workbench } from "../web/oversight/tests/workbench.mjs";

const ROOT = resolve(import.meta.dirname, "..");
const HERE = join(ROOT, "rust/holdback/target/release/holdback");
const args = process.argv.slice(2);
const bins = args.flatMap((a, i) => (a === "--bin" ? [resolve(args[i + 1])] : []));

/** What is measured: how it reads, its unit, and the most that `--check` lets pass. */
const MEASURES = {
  start: ["From the command to a page that answers", "ms", 1000],
  firstList: ["First list of 25 sessions", "ms", 3000],
  picture: ["From opening the page to the picture of the large session", "ms", 800],
  turnEnd: ["At the end of a turn: from the hook to the line in the terminal", "ms", 600],
  seen: ["From a step of the agent to the page", "ms", 1200],
  againCpu: ["Asking for list and session again, nothing new: CPU", "ms", 60],
  againGit: ["The same: git processes", "", 0],
  idleCpu: ["Page open for a minute, nothing happens: CPU of holdback", "ms", 1500],
  idlePage: ["The same: CPU of the page", "ms", 400],
  stepCpu: ["One step of the agent, page open: CPU of holdback", "ms", 250],
  stepPage: ["The same: CPU of the page", "ms", 120],
  enter: ["From a click on another project to its picture", "ms", 800],
  asked: ["From the question of an agent in another project to the page", "ms", 1200],
  otherCpu: ["One step of an agent in another project: CPU of holdback", "ms", 100],
  awayCpu: ["Page out of sight for a minute, nothing happens: CPU of holdback", "ms", 1000],
  workPage: ["Three requests under way for a minute: CPU of the page", "ms", 1500],
  memory: ["Memory of holdback after all this", "MB", 90],
  heap: ["Memory of the page's script", "MB", 10],
  weight: ["The page, compressed", "KB", 100],
  program: ["The program", "MB", 32],
};

// The same numbers in every run.
let seed = 7;
const rand = () => ((seed = (seed * 48271) % 2147483647) / 2147483647);
const pick = (list) => list[Math.floor(rand() * list.length)];
const median = (list) => [...list].sort((a, b) => a - b)[Math.floor(list.length / 2)];
const WORDS = "order queue ledger invoice retry window budget region parser cursor batch signal tenant shard replica digest".split(" ");
const line = (n) => `${" ".repeat(4 * (n % 3))}let ${pick(WORDS)}_${n} = ${pick(WORDS)}.${pick(WORDS)}(${Math.floor(rand() * 900)}, "${pick(WORDS)} ${pick(WORDS)}");`;
const code = (lines) => Array.from({ length: lines }, (_, i) => line(i)).join("\n");
// Most of the world does not write its notes in ASCII, and many tools draw with signs beyond it.
const NOTES = ["订单先进队列，再写账本。", "重试三次之后放弃，把原因记下来。", "窗口按区域划分，预算每小时重算一次。", "✓ 游标落在批次末尾", "│ 副本 │ 分片 │ 摘要 │"];
const notes = (lines) => Array.from({ length: lines }, (_, i) => `${i % 3 ? pick(NOTES).repeat(2) : `- ${pick(WORDS)} ${pick(WORDS)}: ${pick(NOTES)}`} ${pick(WORDS)}_${i}`).join("\n");

/** Writes the record of a session as Claude Code does, with the copies of file contents that it keeps. */
class Record {
  constructor(path, cwd, id, at, agent) {
    Object.assign(this, { path, cwd, id, at, agent, n: 0, rows: [] });
  }
  row(type, message, more = {}) {
    this.at += 2 + Math.floor(rand() * 6);
    this.rows.push(JSON.stringify({ parentUuid: `u${this.n}`, isSidechain: !!this.agent, agentId: this.agent, userType: "external", cwd: this.cwd, sessionId: this.id, version: "2.1.0", gitBranch: "main", type, message, uuid: `u${++this.n}`, timestamp: new Date(this.at * 1000).toISOString(), ...more }));
  }
  ask(text) {
    this.row("user", { role: "user", content: text });
  }
  say(text, end = false) {
    this.row("assistant", { role: "assistant", model: "made-up", content: [{ type: "text", text }], stop_reason: end ? "end_turn" : "tool_use" });
  }
  call(name, input, output, result = output) {
    const id = `toolu_${this.agent ?? this.id.slice(0, 4)}_${this.n}`;
    this.row("assistant", { role: "assistant", model: "made-up", content: [{ type: "thinking", thinking: "", signature: "x".repeat(600) }], stop_reason: "tool_use" });
    this.row("assistant", { role: "assistant", model: "made-up", content: [{ type: "tool_use", id, name, input }], stop_reason: "tool_use" });
    this.row("user", { role: "user", content: [{ type: "tool_result", tool_use_id: id, content: output }] }, { toolUseResult: result });
  }
  /** Starts a subagent, which works while this one goes on. It reads more than it changes. */
  help(files, n) {
    const agent = `a${n}`;
    const call = `toolu_${this.id.slice(0, 4)}_${this.n}`;
    this.call("Agent", { description: `Look at the ${pick(WORDS)}`, prompt: "…", run_in_background: true }, "Launched.", { isAsync: true, status: "async_launched", agentId: agent });
    const path = join(this.path.replace(/\.jsonl$/, ""), "subagents", `agent-${agent}.jsonl`);
    const other = new Record(path, this.cwd, this.id, this.at, agent);
    other.ask("Look around, then change what has to change");
    for (let i = 0; i < 40; i++) other.step(files, i * 3 + (i % 4 ? 0 : 1));
    other.say("Done.", true);
    other.save();
    writeFileSync(path.replace(/\.jsonl$/, ".meta.json"), JSON.stringify({ agentType: "general-purpose", description: `Look at the ${pick(WORDS)}`, toolUseId: call }));
  }
  step(files, i) {
    const file = join(this.cwd, pick(files));
    if (i % 7 === 6) this.call("Bash", { command: pick(["cargo test", "npm test", "cargo clippy"]), description: "Check" }, `running ${200 + i} tests\n${"test ok\n".repeat(120)}\ntest result: ok. ${200 + i} passed; 0 failed; 0 ignored`, { stdout: "…", stderr: "" });
    else if (i % 7 === 3) this.call("Bash", { command: `cat docs/${pick(WORDS)}.md`, description: "Read the notes" }, notes(300), { stdout: "…", stderr: "" });
    else if (i % 21 === 5) this.call("Bash", { command: `sed -i '' 's/${pick(WORDS)}/${pick(WORDS)}/' ${pick(files)}`, description: "Rename" }, "", { stdout: "", stderr: "" });
    else if (i % 3 === 1) this.call("Edit", { file_path: file, old_string: code(4), new_string: code(6) }, `The file ${file} has been updated.`, { filePath: file, originalFile: code(160), structuredPatch: [] });
    else this.call("Read", { file_path: file }, code(110), { type: "text", file: { filePath: file, content: code(110) } });
  }
  save() {
    mkdirSync(dirname(this.path), { recursive: true });
    appendFileSync(this.path, `${this.rows.join("\n")}\n`);
    utimesSync(this.path, this.at, this.at);
    this.rows = [];
  }
}

/** A repository with 300 files and the home of someone whose agents worked on it, and elsewhere. */
function world() {
  seed = 7;
  const base = realpathSync(mkdtempSync(join(tmpdir(), "holdback-speed-")));
  const [home, repo, tools] = ["home", "work/orders", "tools"].map((d) => join(base, d));
  for (const d of [home, repo, tools]) mkdirSync(d, { recursive: true });
  const files = Array.from({ length: 300 }, (_, i) => `${pick(["src", "src/api", "src/queue", "web/src", "tests"])}/${pick(WORDS)}_${i}.${i % 4 ? "rs" : "ts"}`);
  const now = Math.floor(Date.now() / 1000);
  const place = (dir) => join(home, ".claude/projects", dir.replace(/[^A-Za-z0-9]/g, "-"));
  const commit = (repo, files) => {
    for (const f of files) {
      mkdirSync(dirname(join(repo, f)), { recursive: true });
      writeFileSync(join(repo, f), `${code(60)}\n`);
    }
    git(repo, now, "init", "-qb", "main");
    git(repo, now, "add", "-A");
    git(repo, now - 9 * 86400, "commit", "-qm", "Start");
  };
  const git = (cwd, at, ...a) => execFileSync("git", a, { cwd, stdio: "ignore", env: { ...process.env, GIT_AUTHOR_DATE: `${at} +0000`, GIT_COMMITTER_DATE: `${at} +0000`, GIT_AUTHOR_NAME: "Made Up", GIT_COMMITTER_NAME: "Made Up", GIT_AUTHOR_EMAIL: "made@up.test", GIT_COMMITTER_EMAIL: "made@up.test", GIT_CONFIG_GLOBAL: "/dev/null" } });
  commit(repo, files);
  // Every call of git leaves a file behind, with the time it took of the processor.
  const real = process.env.PATH.split(delimiter).map((d) => join(d, "git")).find(existsSync);
  const calls = join(base, "git-calls");
  mkdirSync(calls);
  writeFileSync(join(tools, "git"), `#!/bin/sh\n'${real}' "$@"\ncode=$?\ntimes >> '${calls}'/$$\nexit $code\n`);
  chmodSync(join(tools, "git"), 0o755);
  for (let s = 1; s < 25; s++) {
    const id = `${String(s).padStart(8, "0")}-0000-4000-8000-000000000000`;
    const r = new Record(join(place(repo), `${id}.jsonl`), repo, id, now - s * 7200);
    r.ask(`Tidy the ${pick(WORDS)} of the ${pick(WORDS)} (${s})`);
    for (let i = 0; i < 24; i++) r.step(files, i + s);
    r.say(`The ${pick(WORDS)} is tidy. All tests pass.`, true);
    r.save();
  }
  const id = "99999999-0000-4000-8000-000000000000";
  const large = new Record(join(place(repo), `${id}.jsonl`), repo, id, now - 26000);
  large.ask("Move the orders to the new queue");
  for (let i = 0; large.rows.reduce((n, r) => n + r.length, 0) < 1e6 || i < 2000; i++) {
    if (i % 60 === 59) large.ask(`Now the ${pick(WORDS)} as well`);
    large.step(files.slice(0, 40), i);
    if (i % 50 === 25) large.help(files.slice(0, 40), i);
    if (i % 200 === 199) large.save();
  }
  // What the agent left in the folder, and a last edit that no check has seen.
  const leave = (dir) => files.slice(0, 40).forEach((f, i) => i % 3 || appendFileSync(join(dir, f), `${code(20)}\n`));
  leave(repo);
  large.step(files.slice(0, 1), 1);
  large.at = now - 20;
  large.save();
  // Two more projects, and what scripts left behind in folders that are gone. So far the numbers drawn depend on how long
  // the path of the folder is.
  seed = 11;
  const others = ["shop", "docs"].flatMap((name, i) => {
    const dir = join(base, "work", name);
    commit(dir, files.slice(0, 40));
    leave(dir);
    return [1, 2, 3].map((s) => {
      const id = `${i}${s}`.padStart(8, "7") + "-0000-4000-8000-000000000000";
      const r = new Record(join(place(dir), `${id}.jsonl`), dir, id, now - s * 9000);
      r.ask(`Tidy the ${pick(WORDS)} (${s})`);
      for (let j = 0; j < 60; j++) r.step(files.slice(0, 40), j);
      r.step(files.slice(0, 1), 1);
      r.say("It is tidy. All tests pass.", true);
      r.save();
      return r;
    });
  });
  for (let i = 0; i < 1000; i++) {
    const id = `${i}`.padStart(8, "5") + "-0000-4000-8000-000000000000";
    const r = new Record(join(place(`/private/tmp/run-${i}`), `${id}.jsonl`), `/private/tmp/run-${i}`, id, now - i * 900 - 60);
    r.ask("Say yes");
    r.say("Yes.", true);
    r.save();
  }
  /** How often git was called, and the processor time of those calls in ms. */
  const gits = () => {
    const said = readdirSync(calls).flatMap((f) => readFileSync(join(calls, f), "utf8").trim().split("\n")).filter((_, i) => i % 2);
    return [said.length, said.join(" ").split(/\s+/).filter(Boolean).reduce((n, x) => n + x.split("m").reduce((m, y) => m * 60 + parseFloat(y), 0), 0) * 1000];
  };
  return { base, home, repo, files, large, others, gits, path: `${tools}${delimiter}${process.env.PATH}` };
}

const free = () => new Promise((done) => {
  const probe = createServer().listen(0, "127.0.0.1", () => {
    const { port } = probe.address();
    probe.close(() => done(port));
  });
});

/** The processor time of a process in ms, without what it started. */
function own(pid) {
  if (process.platform === "linux") {
    const f = readFileSync(`/proc/${pid}/stat`, "utf8").split(") ")[1].split(" ");
    return (Number(f[11]) + Number(f[12])) * 10;
  }
  const said = execFileSync("ps", ["-o", "time=", "-p", `${pid}`], { encoding: "utf8" }).trim();
  return said.split(":").reduce((n, p) => n * 60 + Number(p), 0) * 1000;
}
const memory = (pid) => Number(execFileSync("ps", ["-o", "rss=", "-p", `${pid}`], { encoding: "utf8" })) / 1024;

async function measure(bin, chrome) {
  const w = world();
  const port = await free();
  const env = { PATH: w.path, HOME: w.home, TMPDIR: w.base, HOLDBACK_STATE_DIR: join(w.base, "state"), HOLDBACK_CONFIG_DIR: join(w.base, "config"), HOLDBACK_NO_BROWSER: "1", HOLDBACK_NO_SERVICE_CTL: "1", HOLDBACK_PORT: "9" };
  const got = {};
  let t = performance.now();
  const child = spawn(bin, ["watch", "--no-open", "--port", `${port}`, "--repo", w.repo], { env, cwd: w.repo, stdio: ["ignore", "ignore", "pipe"] });
  const seen = [];
  try {
    const url = await new Promise((done, fail) => {
      createInterface({ input: child.stderr }).on("line", (l) => {
        seen.push(l);
        const link = l.match(/http:\S+/);
        if (link) done(link[0]);
      });
      child.once("exit", () => fail(new Error(`holdback stopped: ${seen.join("\n")}`)));
    });
    const { origin, hash } = new URL(url);
    const key = new URLSearchParams(hash.slice(1)).get("token");
    const ask = async (path) => {
      const from = performance.now();
      const answer = await fetch(origin + path, { headers: { "x-holdback-secret": key } });
      if (!answer.ok) throw new Error(`${path.split("?")[0]} answered ${answer.status}`);
      return { said: await answer.text(), ms: performance.now() - from };
    };
    const page = await (await fetch(origin)).text();
    got.start = performance.now() - t;
    got.weight = gzipSync(page, { level: 9 }).length / 1024;
    got.program = statSync(bin).size / 1024 / 1024;

    const list = await ask(`/api/sessions?repo=${encodeURIComponent(w.repo)}`);
    got.firstList = list.ms;
    if (JSON.parse(list.said).sessions.length !== 25) throw new Error("not every session is listed");

    // A page that asks for both again, when nothing is new.
    const both = [`/api/sessions?repo=${encodeURIComponent(w.repo)}`, `/api/session?session=${encodeURIComponent(w.large.path)}`];
    for (const path of both) await ask(path);
    const cpu = () => own(child.pid) + w.gits()[1];
    let [from, calls] = [cpu(), w.gits()[0]];
    for (let i = 0; i < 10; i++) for (const path of both) await ask(path);
    got.againCpu = (cpu() - from) / 10;
    got.againGit = (w.gits()[0] - calls) / 10;

    // The hook that says in the terminal what a turn left open reads the session by itself.
    const stop = JSON.stringify({ hook_event_name: "Stop", session_id: w.large.id, transcript_path: w.large.path, cwd: w.repo, last_assistant_message: "Done." });
    const ends = [];
    for (let i = 0; i < 5; i++) {
      t = performance.now();
      const line = execFileSync(bin, ["next", "--hook"], { env, cwd: w.repo, input: stop, encoding: "utf8" });
      ends.push(performance.now() - t);
      if (!i && !line.includes("holdback")) throw new Error("the end of a turn says nothing");
    }
    got.turnEnd = median(ends);

    const link = `${url}&session=${encodeURIComponent(w.large.path)}`;
    const p = await chrome.page(link, { width: 1280, height: 860, lang: "en" });
    await p.until("document.querySelector('.tape, .board')", "the picture", 30_000);
    got.picture = await p.js("performance.now()");
    await p.cdp("Performance.enable");
    const busy = async () => Object.fromEntries((await p.cdp("Performance.getMetrics")).result.metrics.map((m) => [m.name, m.value]));

    await sleep(2500);
    let was = await busy();
    from = cpu();
    await sleep(12_000);
    let now = await busy();
    got.idleCpu = (cpu() - from) * 5;
    got.idlePage = (now.TaskDuration - was.TaskDuration) * 5000;

    // The agent makes a step, and the page shows it: the page says what the agent said last.
    was = await busy();
    from = cpu();
    const waits = [];
    for (let i = 0; i < 6; i++) {
      w.large.at = Math.floor(Date.now() / 1000) - 1;
      w.large.step(w.files.slice(0, 40), 1000 + i);
      w.large.say(`Now at part ${i} of the move.`);
      t = performance.now();
      w.large.save();
      await p.until(`document.body.innerText.includes("Now at part ${i} of the move")`, `step ${i}`, 20_000);
      waits.push(performance.now() - t);
      await sleep(300 + 211 * i);
    }
    now = await busy();
    got.seen = median(waits);
    got.stepCpu = (cpu() - from) / waits.length;
    got.stepPage = ((now.TaskDuration - was.TaskDuration) * 1000) / waits.length;

    // The other projects, where the program knows of them.
    if (await ask(`/api/projects?repo=${encodeURIComponent(w.repo)}`).catch(() => null)) {
      const strip = (name) => `[...document.querySelectorAll(".others button")].find((b) => b.textContent.startsWith("${name}"))`;
      await p.until(`${strip("shop")}?.querySelector(".n") && ${strip("docs")}?.querySelector(".n")`, "what is open in the other projects", 30_000);
      await sleep(1000);
      const [other] = w.others;
      from = cpu();
      for (let i = 0; i < 6; i++) {
        other.at = Math.floor(Date.now() / 1000) - 1;
        other.step(w.files.slice(0, 40), 1000 + i);
        other.save();
        await sleep(1500);
      }
      got.otherCpu = (cpu() - from) / 6;

      const note = join(w.home, ".claude/sessions/1.json");
      mkdirSync(dirname(note), { recursive: true });
      const says = (status, waitingFor) => writeFileSync(note, JSON.stringify({ pid: process.pid, sessionId: other.id, status, waitingFor, statusUpdatedAt: Date.now() }));
      const asks = [];
      for (let i = 0; i < 5; i++) {
        says("busy");
        await p.until(`${strip("shop")}.querySelector(".pulse")`, "the agent at work", 20_000);
        await sleep(200 + 311 * i);
        t = performance.now();
        says("waiting", "permission prompt");
        await p.until(`${strip("shop")}.innerText.includes("?")`, "the question", 20_000);
        asks.push(performance.now() - t);
      }
      got.asked = median(asks);
      rmSync(note);

      const ways = [];
      const home = basename(w.repo);
      for (const name of ["docs", home, "shop", home, "docs"]) {
        await p.until(strip(name), name, 20_000);
        ways.push(await p.js(`new Promise((done) => {
          const from = performance.now();
          (function look() {
            if (document.querySelector(".proj").textContent.startsWith("${name}") && document.querySelector(".main[aria-busy=false] .tape")) done(performance.now() - from);
            else requestAnimationFrame(look);
          })();
          ${strip(name)}.click();
        })`));
        await sleep(400);
      }
      got.enter = median(ways);

      await p.js(`(Object.defineProperty(document, "hidden", { get: () => true }), document.dispatchEvent(new Event("visibilitychange")), 0)`);
      await sleep(5000);
      from = cpu();
      await sleep(12_000);
      got.awayCpu = (cpu() - from) * 5;
    }
    got.heap = (await busy()).JSHeapUsedSize / 1024 / 1024;
    got.memory = memory(child.pid);
    if (p.errors.length) throw new Error(`the page said: ${p.errors[0]}`);
    await p.close();
  } catch (e) {
    console.error(`holdback said: ${seen.slice(-5).join("\n")}`);
    throw e;
  } finally {
    child.kill("SIGKILL");
    rmSync(w.base, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
  }
  return got;
}

/** What the page spends on what moves in it while an agent works through three requests. */
async function moving(bin, chrome) {
  const bench = await workbench({ bin, pace: 60_000, lang: "en" });
  try {
    const p = await visit(chrome, bench, { lang: "en-US" });
    await p.focus();
    await p.press("Enter");
    await p.until("document.querySelector('.hole .go:disabled') && document.querySelectorAll('.tag .spin').length === 2", "the work");
    // What comes once, such as the other projects, is over by then.
    await sleep(3000);
    await p.cdp("Performance.enable");
    const spent = async () => (await p.cdp("Performance.getMetrics")).result.metrics.find((m) => m.name === "TaskDuration").value;
    // Ten seconds hold a tenth of a second of work, and one of them can differ from the next by half.
    const times = [];
    for (let i = 0; i < 3; i++) {
      const from = await spent();
      await sleep(10_000);
      times.push((await spent()) - from);
    }
    await p.close();
    return times.sort((a, b) => a - b)[1] * 6000;
  } finally {
    await bench.stop();
  }
}

const chrome = await browser();
const all = [];
for (const bin of bins.length ? bins : [HERE]) {
  const version = execFileSync(bin, ["--version"], { encoding: "utf8" }).trim();
  all.push({ version, bin, got: { ...(await measure(bin, chrome)), workPage: await moving(bin, chrome) } });
}
await chrome.close();

const show = (v, unit) => v === undefined ? "none" : `${v >= 100 ? Math.round(v).toLocaleString("en-US") : v.toFixed(1)}${unit && ` ${unit}`}`;
const wide = Math.max(...Object.values(MEASURES).map(([name]) => name.length));
console.log(`${"".padEnd(wide)}  ${all.map((a) => a.version.padStart(16)).join("")}`);
/** The same program differs by this much from one run to the next. */
const NOISE = { ms: 30, MB: 5, KB: 3, "": 0 };
/** A system counts the time of a process in steps of 10 ms, and of these minutes a fifth is looked at: one step reads as 50 ms. */
const STEPS = { idleCpu: 100, awayCpu: 100 };
let bad = 0;
for (const [k, [name, unit, limit]] of Object.entries(MEASURES)) {
  const [first, last] = [all[0].got[k], all.at(-1).got[k]];
  // What the first program does not do yet has nothing to keep up with.
  const most = all.length > 1 && first !== undefined ? Math.min(1.4 * first + (STEPS[k] ?? NOISE[unit]), Math.max(limit, first * 1.4)) : limit;
  const over = args.includes("--check") && last > most;
  bad += over;
  console.log(`${name.padEnd(wide)}  ${all.map((a) => show(a.got[k], unit).padStart(16)).join("")}${over ? `   over ${show(most, unit)}` : ""}`);
}
const limits = { version: "most", ...Object.fromEntries(Object.entries(MEASURES).map(([k, [, , most]]) => [k, most])) };
const out = join(ROOT, "bench/results/speed");
mkdirSync(out, { recursive: true });
writeFileSync(join(out, `${new Date().toISOString().replace(/[:.]/g, "-")}.json`), `${JSON.stringify([...all.map(({ version, got }) => ({ version, ...got })), limits], null, 1)}\n`);
process.exit(bad ? 1 : 0);
