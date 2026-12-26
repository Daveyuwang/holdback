// The real workbench on its made-up project, with a state folder of its own and an agent that works fast. No model is
// called and nothing of the user's is read.
import { spawn } from "node:child_process";
import { appendFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { sleep } from "./chrome.mjs";

export const BINARY = process.env.HOLDBACK ?? resolve(import.meta.dirname, "../../../rust/holdback/target/release/holdback");

// One exit handler for all the demos still running when a test or recording stops early.
const running = new Map();
process.once("exit", () => {
  for (const [child, home] of running) {
    child.kill("SIGKILL");
    rmSync(home, { recursive: true, force: true });
  }
});

/** The sessions of the example. */
const SESSIONS = {
  discount: { id: "/11110000", title: ["Raise the enterprise", "把企业折扣"] },
  split: { id: "/22220000", title: ["Split billing", "把计费拆成"] },
  refund: { id: "/33330000", title: ["Write refunds", "给退款加"] },
  queue: { id: "/44440000", title: ["Move the scheduled", "把定时任务"] },
  password: { id: "/55550000", title: ["Move the database", "把数据库密码"] },
  export: { id: "/66660000", title: ["Explain the export", "解释一下导出"] },
  // Two in projects of their own.
  pay: { id: "/77770000", title: ["Offer Apple Pay", "结账页支持"] },
  search: { id: "/88880000", title: ["Rank the search", "给搜索结果"] },
  round: { id: "77777777-", title: ["Clean up the rounding", "整理取整"] },
};

const free = () =>
  new Promise((done) => {
    const probe = createServer().listen(0, "127.0.0.1", () => {
      const { port } = probe.address();
      probe.close(() => done(port));
    });
  });

/** Starts `holdback demo`. `pace` is the time the pretend agent takes for a step, and `user` a home folder that is there
 * already. */
export async function workbench({ pace = 30, args = ["demo"], lang = "zh", bin = BINARY, user } = {}) {
  if (!existsSync(bin)) throw new Error(`no ${bin}; run cargo build --release first`);
  const home = mkdtempSync(join(tmpdir(), "holdback-page-"));
  const env = { PATH: process.env.PATH, HOME: user ?? home, HOLDBACK_STATE_DIR: join(home, "state"), HOLDBACK_CONFIG_DIR: join(home, "config"), HOLDBACK_NO_BROWSER: "1", HOLDBACK_NO_SERVICE_CTL: "1", HOLDBACK_PORT: "9" };
  const child = spawn(bin, [...args, "--no-open", "--port", `${await free()}`, "--pace", `${pace}`], { env, cwd: home, stdio: ["ignore", "ignore", "pipe"] });
  running.set(child, home);
  const url = await new Promise((done, fail) => {
    const seen = [];
    createInterface({ input: child.stderr }).on("line", (line) => {
      seen.push(line);
      const link = line.match(/http:\S+/);
      if (link) done(link[0]);
    });
    child.once("exit", () => fail(new Error(`holdback stopped: ${seen.join("\n")}`)));
  });
  const at = new URL(url);
  const key = new URLSearchParams(at.hash.slice(1)).get("token");
  const ask = async (path, body) => {
    const answer = await fetch(at.origin + path, { headers: { "x-holdback-secret": key, ...(body && { "content-type": "application/json" }) }, ...(body && { method: "POST", body: JSON.stringify(body) }) });
    return answer.json();
  };
  const stop = async () => {
    if (child.exitCode === null && child.signalCode === null) {
      const gone = new Promise((done) => child.once("exit", done));
      child.kill("SIGINT");
      await gone;
    }
    rmSync(home, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
    running.delete(child);
  };

  let made;
  /** Where the records of the example's sessions are, and the project that each belongs to. */
  const record = async (name) => {
    made ??= ask("/api/do", { do: "example", session: "", lang }).then(async ({ repo }) => {
      const at = (what, repo) => ask(`/api/${what}?repo=${encodeURIComponent(repo)}`);
      const all = [repo, ...(await at("projects", repo)).projects.map((p) => p.repo)];
      return new Map((await Promise.all(all.map(async (repo) => (await at("sessions", repo)).sessions.map((s) => [s.id, repo])))).flat());
    });
    return [...(await made).keys()].find((id) => id.includes(SESSIONS[name].id));
  };
  const project = async (name) => {
    const id = await record(name);
    return (await made).get(id);
  };
  /** Does what a button of the page does. */
  const act = async (name, what, more) => ask("/api/do", { do: what, session: await record(name), repo: await project(name), ...more });
  const see = async (name) => ask(`/api/session?session=${encodeURIComponent(await record(name))}`);
  const kept = async (name) => ask(`/api/kept?session=${encodeURIComponent(await record(name))}`);
  const until = async (name, done) => {
    for (const end = Date.now() + 20_000; Date.now() < end; await sleep(50)) if (done(await see(name))) return;
    throw new Error(`the session ${name} never got there`);
  };
  /** What reached the agent of a session, word for word as its client recorded it. Waits for `n` messages. */
  const heard = async (name, n = 0) => {
    for (const end = Date.now() + 10_000; n && Date.now() < end && (await heard(name)).length < n; ) await sleep(50);
    const rows = readFileSync(await record(name), "utf8").trim().split("\n").filter((l) => !l.startsWith("{broken")).map((l) => JSON.parse(l));
    return rows.filter((r) => r.type === "user").map((r) => `${r.message.content}`.match(/from command "Stop": ([^]*)\n<\/system-reminder>/)?.[1]).filter(Boolean);
  };
  /** Adds a finished command to the record of a session, as if its agent had run it. */
  const ran = async (name, command, exit, output, said) => {
    const path = await record(name);
    const { cwd, sessionId } = JSON.parse(readFileSync(path, "utf8").trim().split("\n").at(-1));
    const id = `added-${Math.random()}`;
    const row = (type, message) => `${JSON.stringify({ type, message: { role: type, ...message }, cwd, sessionId, timestamp: new Date().toISOString() })}\n`;
    const rows = [
      row("assistant", { stop_reason: "tool_use", content: [{ type: "tool_use", id, name: "Bash", input: { command } }] }),
      row("user", { content: [{ type: "tool_result", tool_use_id: id, content: exit ? `Exit code ${exit}\n${output}` : output, is_error: exit > 0 }] }),
      row("assistant", { stop_reason: "end_turn", content: [{ type: "text", text: said }] }),
    ];
    appendFileSync(path, rows.join(""));
  };
  /** What the client of a session notes about it: since `ago` seconds its agent waits for the user, or it works. */
  const asks = async (name, ago = 30) => {
    const path = await record(name);
    const dir = join(dirname(dirname(dirname(path))), "sessions");
    mkdirSync(dir, { recursive: true });
    const note = { pid: child.pid, sessionId: basename(path, ".jsonl"), status: ago ? "waiting" : "busy", waitingFor: ago ? "permission prompt" : undefined, statusUpdatedAt: Date.now() - ago * 1000 };
    writeFileSync(join(dir, `${name}.json`), JSON.stringify(note));
  };
  /** Adds records to a session that nobody can read. */
  const spoil = async (name, n) => appendFileSync(await record(name), "{broken\n".repeat(n));
  return { url, home, ask, stop, child, record, project, see, kept, until, do: act, heard, ran, asks, spoil };
}

/** Opens the page, with the words that the tests say again and again. */
export async function visit(chrome, bench, options = {}) {
  const page = await chrome.page(bench.url, options);
  const q = JSON.stringify;
  const box = 'document.querySelector("#say")';
  const more = {
    has: (sel) => page.js(`!!document.querySelector(${q(sel)})`),
    count: (sel) => page.js(`document.querySelectorAll(${q(sel)}).length`),
    text: (sel) => page.js(`document.querySelector(${q(sel)})?.innerText.trim() ?? ""`),
    click: (sel, i = 0) => page.js(`(() => { const e = document.querySelectorAll(${q(sel)})[${i}]; if (!e) throw new Error("not there: " + ${q(sel)}); e.focus(); e.click(); })()`),
    /** Looks at another session of the example. */
    go: async (name) => {
      await page.js(`(() => { const e = [...document.querySelectorAll(".ses")].find((e) => ${q(SESSIONS[name].title)}.some((t) => e.title.startsWith(t))); if (!e) throw new Error("no session ${name}"); e.click(); })()`);
      await page.until(`document.querySelector(".ses[aria-current=page]") && document.querySelector(".who, h1")`, `the session ${name}`);
      await page.until(`document.querySelector(".main[aria-busy=false] #say")`, `the box of ${name}`);
    },
    /** Goes to another project by its name in the strip. */
    enter: async (name) => {
      await page.until(`[...document.querySelectorAll(".others button")].some((b) => b.innerText.startsWith(${q(name)}) || b.textContent.startsWith(${q(name)}))`, `${name} in the strip`);
      await page.js(`[...document.querySelectorAll(".others button")].find((b) => b.textContent.startsWith(${q(name)})).click()`);
      await page.until(`document.querySelector(".proj").textContent.startsWith(${q(name)}) && document.querySelector(".main[aria-busy=false] #say")`, `the project ${name}`);
    },
    /** What the strip says about the other projects. */
    others: () => page.js(`[...document.querySelectorAll(".others button")].map((b) => b.textContent)`),
    /** How many things are open here, as the list says. */
    open: () => page.js(`parseInt(document.querySelector(".ses[aria-current] .n")?.textContent ?? "0")`),
    box: () => page.js(`${box}.value`),
    ghost: () => page.js(`document.querySelector(".ghost")?.firstChild.textContent ?? ""`),
    focus: () => page.js(`${box}.focus()`),
    type: (text) => page.cdp("Input.insertText", { text }),
    /** Types `text` in place of what stands in the box, once the page has put the caret where it wants it. */
    replace: async (text) => {
      await page.js(`new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))).then(() => (${box}.focus(), ${box}.select()))`);
      await (text ? more.type(text) : page.press("Backspace"));
    },
    toast: (text) => page.until(`document.querySelector(".toast")?.innerText.includes(${q(text)})`, `the note "${text}"`),
    undo: () => more.click(".toast button"),
    copied: () => page.js("window.COPIED"),
  };
  await page.until('document.querySelector("#say, .empty, h1.plain")', "the page");
  return Object.assign(page, more);
}
