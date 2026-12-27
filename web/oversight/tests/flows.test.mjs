// What a user does on the page, from the first click to the agent's answer. Each flow has a made-up project of its own,
// whose agent takes the message through the real mailbox, changes files and runs its tests.
import assert from "node:assert/strict";
import { readdirSync } from "node:fs";
import { join } from "node:path";
import { after, before, describe, it } from "node:test";
import { browser, sleep } from "./chrome.mjs";
import { visit, workbench } from "./workbench.mjs";

const { equal, deepEqual, ok, match } = assert;
const ALL = "重跑 npm test，给 discount.rs:10 补测试，改回 ci.yml";
const PR = "[...document.querySelectorAll('.who .btn')].find((e) => e.innerText.trim() === 'PR')";
const STOP = ".who [aria-label='停下']";

let chrome;
before(async () => {
  chrome = await browser();
});
after(() => chrome.close());

/** `from` gives the address that the browser opens first, for a way to the page other than its own link. */
const flow = (name, run, { bench: how, from = (url) => url, ...page } = {}) =>
  it(name, async () => {
    const bench = await workbench(how);
    try {
      const p = await visit(chrome, { url: from(bench.url) }, page);
      await run(p, bench);
      deepEqual(p.errors, []);
      await p.close();
    } finally {
      await bench.stop();
    }
  });

describe("flows", { concurrency: 6, timeout: 60_000 }, () => {
  flow("a link elsewhere opens it, as in the terminal of an app", async (p) => equal(await p.open(), 3), {
    from: (url) => `data:text/html,${encodeURIComponent(`<script>location.href = ${JSON.stringify(url)}</script>`)}`,
  });

  flow("what subagents do is on the picture, and only the session's own agent can be stopped", async (p, bench) => {
    await p.go("queue");
    const agents = "[...document.querySelectorAll('[data-agents] .agent')]";
    equal(await p.js(`${agents}.map((e) => e.dataset.tip + (e.matches(".on") ? " …" : "")).join("，")`), "搬邮件任务，搬导出任务，给两个任务写测试，查旧的调用，找出慢查询，比较连接池大小 …");
    deepEqual(await p.js(`${agents}.map((e) => e.style.getPropertyValue("--y"))`), ["0", "0", "0", "0", "0", "1"], "only what overlaps goes beside the line");
    equal(await p.text("[data-agents] .sr"), "1 个在工作");
    ok(await p.has(STOP));
    // The session's own agent ends its turn, and its subagent goes on.
    await bench.ran("queue", "ls", 0, "", "等它比完。");
    await p.until(`!document.querySelector(${JSON.stringify(STOP)})`, "nothing to stop");
    ok(await p.has(".who .pulse"), "the session is still at work");
    ok(await p.has("[data-agents] .pulse"));
  });

  flow(
    "everything open goes out as it stands, and the agent's work closes it",
    async (p, bench) => {
      equal(await p.open(), 3);
      equal(await p.text("h1 .mark"), "测试全部通过");
      equal(await p.js("document.title"), "(10) holdback");
      equal(await p.box(), ALL);
      equal(await p.ghost(), "，然后提交", "the agent's own suggestion is only offered");

      await p.focus();
      await p.press("Enter");
      await p.until("document.querySelector('.hole .go:disabled') && document.querySelectorAll('.tag .spin').length === 2", "all three under way");
      equal(await p.open(), 3, "sending solves nothing yet");
      equal(await p.js("document.querySelector('.turn.mine b').dataset.tip"), ALL, "the message is on the picture");
      deepEqual([await p.box(), await p.js("document.querySelector('#say').placeholder"), await p.js("document.activeElement.id")], ["", "插一句", "say"]);
      equal(await p.js(`!!(${PR})`), false, "no pull request while it works");

      await p.until("!document.querySelector('.hole, .tag, h1 .mark')", "everything closed");
      await p.until("!document.querySelector('.ses[aria-current] .n')", "the list to follow");
      deepEqual([await p.box(), await p.ghost()], ["", "提交"]);
      await p.press("Enter");
      await sleep(300);
      deepEqual(await bench.heard("discount"), [ALL], "Enter alone does not take a suggestion");
      await p.press("Tab");
      equal(await p.box(), "提交");
      await p.press("Enter");
      await p.until("document.querySelectorAll('.commit').length === 1 && document.querySelector('.ghost')", "the commit");
      match(await p.text("h1"), /已提交/);
      equal(await p.ghost(), "开 PR");
      await p.press("Tab");
      await p.press("Enter");
      await p.until("/PR 已开/.test(document.querySelector('h1').innerText)", "the pull request");
      equal(await p.ghost(), "", "nothing is left to suggest");
      deepEqual(await bench.heard("discount"), [ALL, "提交", "开 PR"]);
    },
    { bench: { pace: 450 } },
  );

  flow("a suggestion is taken with Tab, at the end of the text, or by a click", async (p, bench) => {
    const caret = (n) => p.js(`(() => { const t = document.querySelector("#say"); t.focus(); t.setSelectionRange(${n}, ${n}); })()`);
    await caret(2);
    await p.press("ArrowRight");
    equal(await p.box(), ALL, "an arrow inside the text only moves");
    await caret(ALL.length);
    await p.press("ArrowRight");
    equal(await p.box(), `${ALL}，然后提交`);
    await p.replace(ALL);
    equal(await p.ghost(), "，然后提交");
    await p.click(".ghost");
    equal(await p.box(), `${ALL}，然后提交`);
    await p.replace(ALL);
    await p.focus();
    await p.press("Escape");
    deepEqual([await p.ghost(), await p.box(), await p.js("document.activeElement.id")], ["", ALL, "say"], "Escape drops it");
    await p.press("Tab");
    ok((await p.js("document.activeElement.id")) !== "say", "and Tab moves on again");
    deepEqual(await bench.heard("discount"), []);
  });

  flow("both at once: what was open, then the suggestion", async (p, bench) => {
    await p.focus();
    await p.press("Tab");
    await p.press("Enter");
    await p.until("document.querySelectorAll('.commit').length === 1 && !document.querySelector('.hole, .tag')", "all of it");
    deepEqual(await bench.heard("discount"), [`${ALL}，然后提交`]);
  });

  flow("what you type stays yours", async (p, bench) => {
    await p.click(".file .btn:last-child", 1);
    await p.toast("已忽略");
    equal(await p.box(), "重跑 npm test，给 discount.rs:10 补测试", "setting one aside takes it out of the line");
    await p.undo();
    await p.until(`document.querySelector("#say").value === ${JSON.stringify(ALL)}`, "undo to put it back");
    const mine = "先别动 ci.yml，只重跑 npm test";
    await p.replace(mine);
    deepEqual([await p.box(), await p.ghost()], [mine, ""]);
    await p.click(".hole .skip");
    await p.until("document.querySelector('.hole.set')", "the block set aside");
    equal(await p.box(), mine);
    await p.go("refund");
    await p.go("discount");
    equal(await p.box(), mine, "even after a look elsewhere");
    await p.focus();
    await p.press("Enter");
    await p.toast("已送出");
    deepEqual(await bench.heard("discount", 1), [mine]);
  });

  flow("a yellow block sends only itself", async (p, bench) => {
    await p.click(".hole .go");
    await p.until("!document.querySelector('.hole')", "the result");
    await p.until("parseInt(document.querySelector('.ses[aria-current] .n').textContent) === 2", "the list");
    deepEqual(await bench.heard("discount"), ["重跑 npm test"]);
    equal(await p.box(), "给 discount.rs:10 补测试，改回 ci.yml", "the rest stays, and the line follows");
    await p.click("#f-\\.github\\/workflows\\/ci\\.yml .ask");
    await p.until("document.querySelectorAll('.tag').length === 1", "the button above the code to do the same");
    deepEqual((await bench.heard("discount")).at(-1), "改回 ci.yml");
  });

  flow("a run that fails keeps it open and asks for the repair", async (p, bench) => {
    await bench.ran("discount", "cd web && npm test", 1, "      Tests  1 failed | 3 passed (4)", "One test still fails.");
    await p.until("document.querySelector('.hole')?.innerText.includes('修好它')", "the failure");
    match(await p.box(), /^修好 npm test/);
    await p.until("document.querySelector('.ses[aria-current] .mini').lastElementChild.className === 'fail'", "the list to end in red");
    await bench.ran("discount", "cd web && npm test", 0, "      Tests  4 passed (4)", "It passes now.");
    await p.until("!document.querySelector('.hole')", "the pass");
    equal(await p.has("h1 .mark"), false);
  });

  flow("empty and unreadable reruns keep the reminder until tests pass", async (p, bench) => {
    await bench.ran("discount", "cd web && npm test", 1, "      Tests  1 failed | 3 passed (4)", "One test fails.");
    await p.until("document.querySelector('.hole')?.innerText.includes('修好它')", "the failure");
    await bench.ran("discount", "cd web && npm test", 0, "      Tests  0 passed (0)", "Done.");
    await p.until("document.querySelector('.has-hole .dot.last.ask')?.dataset.tip.includes('0 个测试')", "the empty run");
    match(await p.box(), /^重跑 npm test/);
    await bench.ran("discount", "cd web && npm test 2>&1 | wc -l", 0, "17", "Done.");
    await p.until("document.querySelector('.has-hole .sr')?.textContent.includes('看不到上次运行的结果')", "the missing result");
    match(await p.box(), /^重跑 npm test/);
    await bench.ran("discount", "cd web && npm test", 0, "      Tests  4 passed (4)", "It passes now.");
    await p.until("!document.querySelector('.hole')", "tests passed");
  });

  flow(
    "what could not be delivered is kept, copied, and never shown as sent",
    async (p) => {
      await p.focus();
      await p.press("Enter");
      await p.toast("没送到，已复制");
      deepEqual([await p.box(), await p.copied()], [ALL, ALL]);
      deepEqual([await p.count(".spin"), await p.count(".turn.mine")], [0, 0]);
    },
    { before: `const real = fetch; window.fetch = async (url, how) => { if (/"do":"send"/.test(how?.body ?? "")) throw new TypeError("lost"); return real(url, how); };` },
  );

  flow(
    "Codex accepts a queued message without waking up or inviting a duplicate",
    async (p, bench) => {
      equal(await p.js("document.querySelector('.send').getAttribute('aria-label')"), "加入 Codex 队列");
      await p.focus();
      await p.press("Enter");
      await p.go("refund");
      await p.go("discount");
      await p.focus();
      await p.press("Enter");
      await p.js("window.finish()");
      await p.toast("已加入 Codex 队列");
      await p.go("refund");
      await p.go("discount");
      await p.focus();
      await p.press("Enter");
      deepEqual(await p.js("window.requests"), [ALL]);
      deepEqual([await p.box(), await p.open(), await p.has(".who .pulse"), await p.copied()], ["", 3, false, null]);
      equal(await p.js("document.querySelector('#say').placeholder"), "已加入 Codex 队列");
      equal(await p.ghost(), "");
      await bench.ran("discount", "cd web && npm test", 0, "      Tests  4 passed (4)", "It passes now.");
      await p.until("document.querySelector('#say').value === '给 discount.rs:10 补测试，改回 ci.yml'", "a new request after a result");
      await p.replace("Check the diff");
      await p.press("Enter");
      await p.toast("入队结果未知");
      deepEqual([await p.box(), await p.copied()], ["Check the diff", null]);
      await p.press("Enter");
      await p.toast("没送到，已复制");
      deepEqual([await p.box(), await p.copied()], ["Check the diff", "Check the diff"]);
      await p.replace("One more check");
      await p.press("Enter");
      await p.toast("入队结果未知");
      deepEqual([await p.box(), await p.copied()], ["One more check", "Check the diff"]);
      await p.press("Enter");
      await p.go("refund");
      await p.go("discount");
      await p.replace("A new draft");
      await p.js("window.finish()");
      await p.toast("已加入 Codex 队列");
      equal(await p.box(), "A new draft", "a late receipt cannot erase a new draft");
    },
    {
      before: `const real = fetch; window.requests = []; window.fetch = async (url, how) => {
        const body = how?.body ? JSON.parse(how.body) : {};
        if (body.do === "send") {
          const n = window.requests.push(body.text);
          if (n === 2) return Response.json({ unconfirmed: true });
          if (n === 3) return Response.json({ unsent: "away" });
          if (n === 4) return new Response("{");
          await new Promise(done => window.finish = done);
          return Response.json({ queued: true });
        }
        const answer = await real(url, how);
        if (!url.startsWith("/api/session?")) return answer;
        return Response.json({ ...(await answer.json()), reach: "queue", who: "Codex", harness: "codex" }, { headers: answer.headers });
      };`,
    },
  );

  flow("a lost connection shows at once, and the text can still be taken along", async (p, bench) => {
    const gone = new Promise((done) => bench.child.once("exit", done));
    bench.child.kill("SIGINT");
    await gone;
    deepEqual(readdirSync(join(bench.home, "state/example")), [], "Ctrl-C takes the example along");
    await p.until("document.querySelector('.who .off')", "the lost connection", 2_000);
    equal(await p.js("document.querySelector('.send').getAttribute('aria-label')"), "复制");
    await p.focus();
    await p.press("Enter");
    await p.toast("已复制");
    deepEqual([await p.box(), await p.copied()], [ALL, ALL]);
    // and when copying fails as well, the text is there to take
    await p.js("navigator.clipboard.writeText = async () => { throw 1; }; document.execCommand = () => false; 0");
    await p.click(".send");
    await p.toast("请从这里复制");
    equal(await p.js("document.querySelector('.sheet textarea').value"), ALL);
  });

  flow(
    "a message that the agent does not take comes back",
    async (p) => {
      await p.focus();
      await p.press("Enter");
      await p.toast("已送出");
      await p.until("document.querySelector('.toast')?.innerText.includes('没送到，已复制')", "the text to come back", 9_000);
      deepEqual([await p.box(), await p.copied()], [ALL, ALL]);
    },
    {
      // Between page and program, the message is said to be waiting for a session that takes nothing.
      before: `const real = fetch; let sent = false; window.fetch = async (url, how) => {
        const body = how?.body ? JSON.parse(how.body) : {};
        const say = (x) => new Response(JSON.stringify(x));
        if (body.do === "send") return (sent = true), say({ id: "m1" });
        if (body.do === "withdraw") return (sent = false), say({ back: true });
        const answer = await real(url, how);
        if (!sent || !/api.session[?]/.test(url)) return answer;
        return say({ ...(await answer.json()), waiting: ["m1"] });
      };`,
    },
  );

  /** Notes what the page asks for. `HIDE` puts it behind another tab. */
  const noted = `const real = fetch; window.ASKED = []; window.HIDE = false; Object.defineProperty(document, "hidden", { get: () => window.HIDE });
    window.WHERE = []; window.fetch = (url, how) => (ASKED.push(url.split("?")[0]), WHERE.push(url), real(url, how));`;

  flow(
    "a page shows what happens when it happens, and asks for nothing in between",
    async (p, bench) => {
      const asked = () => p.js("window.ASKED.length");
      const turn = (away) => p.js(`(window.HIDE = ${away}, document.dispatchEvent(new Event("visibilitychange")), 0)`);
      await p.until("document.querySelectorAll('.others .n').length === 2", "what is open elsewhere");
      await sleep(700);
      let was = await asked();
      await sleep(2500);
      equal(await asked(), was, "nothing happened");
      await bench.ran("discount", "cd web && npm test", 0, "      Tests  4 passed (4)", "It passes now.");
      await p.until("!document.querySelector('.hole')", "the pass", 2_000);
      await p.until("document.querySelector('.ses[aria-current] .n').textContent.startsWith('2')", "the list as well", 2_000);
      // Out of sight it only waits for what calls the user.
      await turn(true);
      await p.until("window.WHERE.at(-1).includes('away=1')", "a last request");
      was = await asked();
      await bench.ran("discount", "cd web && npm test", 1, "      Tests  1 failed | 3 passed (4)", "One test fails again.");
      await sleep(2500);
      equal(await asked(), was, "nobody is looking");
      equal(await p.has(".hole"), false);
      await turn(false);
      await p.until("document.querySelector('.hole')", "what happened meanwhile", 2_000);
    },
    { before: noted },
  );

  flow(
    "a session that takes long to read is asked for less often",
    async (p, bench) => {
      // The agent writes four times a second, and each answer takes 0.4 s.
      let on = true;
      const writes = (async () => {
        while (on) await Promise.all([bench.spoil("discount", 1), sleep(250)]);
      })();
      await sleep(6_000);
      on = false;
      await writes;
      const times = await p.js("window.TIMES");
      const pauses = times.slice(2).map((t, i) => t - times[i + 1]);
      ok(times.length >= 3 && Math.min(...pauses) >= 1_900, `it asked again after ${pauses.map(Math.round)} ms`);
    },
    {
      before: `const real = fetch; window.TIMES = [];
        window.fetch = async (url, how) => { if (/api.session[?]/.test(url)) { TIMES.push(performance.now()); await new Promise((done) => setTimeout(done, 400)); } return real(url, how); };`,
    },
  );

  flow("the other projects are one click away, and work the same way", async (p, bench) => {
    await p.until("document.querySelectorAll('.others .n').length === 2", "what is open elsewhere");
    deepEqual(await p.others(), ["acme-docs1 件待办", "acme-store? 在等你"]);
    await p.enter("acme-docs");
    deepEqual([await p.count(".ses"), await p.open(), await p.box(), await p.js("document.title")], [1, 1, "重跑 npm test", "(1) holdback"]);
    equal(await p.js("document.activeElement.tagName"), "H1", "the keyboard goes along");
    deepEqual(await p.others(), ["acme-billing在干活7 件待办", "acme-store? 在等你"]);
    await p.focus();
    await p.press("Enter");
    await p.until("!document.querySelector('.hole, .ses .n')", "the agent's work over there");
    deepEqual(await bench.heard("search"), ["重跑 npm test"]);

    await p.enter("acme-store");
    equal((await p.text(".wants")).replace(/\s+/g, " "), "npm publish 在 Claude Code 里回答");
    deepEqual([await p.text(".ses .n"), await p.has(STOP), await p.js(`!!(${PR})`)], ["?\n在等你", false, false]);
    await p.until("document.querySelector('.others').textContent === 'acme-billing在干活7 件待办acme-docs'", "nothing open where the agent worked");
    await p.enter("acme-billing");
    equal(await p.count(".ses"), 7);
  });

  flow(
    "nothing on the page changes until the other project is there",
    async (p) => {
      await p.until("document.querySelectorAll('.others .n').length === 2", "the strip");
      await p.js("window.SLOWLY = 400");
      const now = "[document.querySelector('.proj').textContent, document.querySelector('h1')?.innerText ?? 'nothing'].join()";
      const was = await p.js(now);
      await p.js(`(window.SEEN = [], (function look() { const s = ${now}; if (SEEN.at(-1) !== s) SEEN.push(s); requestAnimationFrame(look); })(), 0)`);
      // A busy computer may draw no frame while the sign is there, so the page itself tells of it.
      const sign = "document.querySelector('.others [aria-busy=true]')?.textContent.slice(0, 9)";
      await p.js(`(new MutationObserver(() => (window.SIGN ??= ${sign})).observe(document.body, { subtree: true, childList: true, attributes: true }), 0)`);
      await p.enter("acme-docs");
      await sleep(300);
      deepEqual(await p.js("window.SEEN"), [was, "acme-docs示例,最相关的排在最前面了。"], "one step");
      equal(await p.js("window.SIGN"), "acme-docs", "a sign that it is on its way");
    },
    { before: `const real = fetch; window.fetch = async (url, how) => { if (window.SLOWLY && /sessions?[?]/.test(url)) await new Promise((done) => setTimeout(done, window.SLOWLY)); return real(url, how); };` },
  );

  flow("a reload stays in the project", async (_, bench) => {
    // The folders of the example, opened as a user's own.
    const [repo, id] = [await bench.project("discount"), await bench.record("discount")];
    const mine = await workbench({ args: ["watch", "--repo", repo], user: id.split("/.claude/")[0] });
    try {
      const p = await visit(chrome, mine);
      equal(await p.has(".chip"), false, "no example");
      await p.enter("acme-docs");
      await p.until("location.hash.includes('acme-docs')", "the address");
      await p.cdp("Page.reload");
      await p.until("document.querySelector('.proj')?.textContent === 'acme-docs' && document.querySelector('.hole')", "the same project");
      deepEqual(p.errors, []);
      await p.close();
    } finally {
      await mine.stop();
    }
  });

  /** A stand-in for the notifications of the computer. `AWAY` puts the page behind another tab. */
  const bell = `window.NOTES = []; window.WHERE = []; window.AWAY = false; const real = fetch; window.fetch = (url, how) => (WHERE.push(url), real(url, how));
    window.Notification = class {
      static permission = sessionStorage.allowed ?? "default";
      static async requestPermission() { return (sessionStorage.allowed = Notification.permission = window.ALLOW ?? "granted"); }
      constructor(title, how) { NOTES.push(Object.assign(this, how, { title, open: true })); }
      close() { this.open = false; }
    };
    Object.defineProperty(document, "hidden", { get: () => window.AWAY }); document.hasFocus = () => !window.AWAY;`;
  const away = (p, on) => p.js(`(window.AWAY = ${on}, document.dispatchEvent(new Event("visibilitychange")), dispatchEvent(new Event(${on} ? "blur" : "focus")), 0)`);
  const notes = (p) => p.js("NOTES.map((n) => [n.title, n.body, n.open].join(' | '))");

  flow(
    "the computer calls when an agent waits, and only while nobody looks",
    async (p, bench) => {
      const tab = () => p.js("[document.title, document.querySelector('link[rel=icon]').href.includes('rect')].join()");
      const plain = await tab();
      await p.click(".drop .btn");
      equal(await p.js("document.querySelector('.menu [role=switch]').getAttribute('aria-checked')"), "false", "nobody asked for it yet");
      await p.click(".menu [role=switch]");
      await p.until("document.querySelector('.menu [role=switch]').getAttribute('aria-checked') === 'true'", "the switch");
      deepEqual(await notes(p), ["holdback | 到时候就像这样 | true"]);
      await p.press("Escape");

      await bench.asks("search");
      await p.until("document.querySelector('.others').textContent === 'acme-docs? 在等你acme-store? 在等你'", "the strip to say so");
      equal((await notes(p)).length, 1, "whoever looks at it sees it");
      equal(await tab(), plain);

      await away(p, true);
      await bench.asks("refund");
      await p.until("NOTES.length === 2", "the call");
      equal((await notes(p))[1], "acme-billing 在等你 | 给退款加审计日志 | true");
      ok((await tab()).startsWith("acme-billing 在等你,"), "the tab says it too");
      await p.js("NOTES[1].onclick()");
      await away(p, false);
      await p.until("document.querySelector('.ses[aria-current=page]').title === '给退款加审计日志'", "the session that called");
      equal(await tab(), plain, "the call is over");
      deepEqual((await notes(p)).map((n) => n.split(" | ")[2]), ["false", "false"]);

      // From another project, and what the agent wants to do.
      await away(p, true);
      await bench.asks("pay", 20);
      await p.until("NOTES.length === 3", "the next call");
      equal((await notes(p))[2], "acme-store 在等你 | npm publish\n结账页支持 Apple Pay | true");
      await p.js("NOTES[2].onclick()");
      await away(p, false);
      await p.until("document.querySelector('.proj').textContent.startsWith('acme-store')", "the project that called");

      await p.cdp("Page.reload");
      await p.until("document.querySelector('.drop .btn')", "the page");
      await p.click(".drop .btn");
      equal(await p.js("document.querySelector('.menu [role=switch]').getAttribute('aria-checked')"), "true", "it stays on");
    },
    { before: bell },
  );

  flow(
    "of several tabs only the last one calls, and only that one asks for anything out of sight",
    async (p, bench) => {
      await p.click(".drop .btn");
      await p.click(".menu [role=switch]");
      const q = await visit(chrome, bench, { before: `sessionStorage.allowed = "granted"; ${bell}` });
      for (const tab of [p, q]) await tab.until("document.querySelectorAll('.others .n').length === 2", "the strip");
      for (const tab of [p, q]) await away(tab, true);
      await q.until("window.WHERE.at(-1).includes('away=1')", "a last request");
      const was = await p.js("window.WHERE.length");
      await bench.asks("refund");
      await q.until("NOTES.length === 1", "the call");
      deepEqual([await notes(q), (await notes(p)).length], [["acme-billing 在等你 | 给退款加审计日志 | true"], 1]);
      equal(await p.js("window.WHERE.length"), was);
      // The other tab comes to the front and leaves again.
      await away(p, false);
      await sleep(300);
      await away(p, true);
      await bench.asks("search");
      await p.until("NOTES.length === 2", "the call in the other tab");
      equal((await notes(q)).length, 1);
      deepEqual(q.errors, []);
      await q.close();
    },
    { before: bell },
  );

  flow(
    "after a message the page offers to call, once",
    async (p) => {
      await p.click(".hole .go");
      await p.toast("停下时叫我");
      await p.click(".toast button");
      await p.until("NOTES.length === 1", "the first notification");
      await p.until("!document.querySelector('.hole')", "the agent's work");
      await p.replace("提交");
      await p.press("Enter");
      await p.toast("已送出");
      equal(await p.has(".toast button"), false);
    },
    { before: bell },
  );

  flow(
    "a browser that allows no notifications is told apart from a switch that is off",
    async (p) => {
      await p.click(".drop .btn");
      await p.click(".menu [role=switch]");
      await p.toast("浏览器不允许发通知");
      equal(await p.js("document.querySelector('.menu [role=switch]').getAttribute('aria-checked')"), "false");
      deepEqual(await notes(p), []);
    },
    { before: `window.ALLOW = "denied"; ${bell}` },
  );

  flow("the name shows whether anything is open", async (p, bench) => {
    const shown = () => p.js("[!!document.querySelector('.logo .door:not(.out)'), document.querySelector('link[rel=icon]').href, document.title]");
    const [door, some, title] = await shown();
    equal(door, true);
    match(some, /^data:image\/svg/);
    match(title, /^\(\d+\) /);
    for (const name of ["discount", "split", "refund", "queue"]) for (const { id } of (await bench.see(name)).open) await bench.do(name, "accept", { item: id });
    await p.until("!document.querySelector('.ses .n')", "nothing open");
    await p.until("document.querySelector('.logo .door.out')", "the door to be empty");
    const [, none, plain] = await shown();
    ok(none !== some, "the icon of the tab says so too");
    equal(plain, "holdback");
  });
  flow(
    "words typed while a message is on its way stay in the box",
    async (p, bench) => {
      await p.focus();
      await p.press("Enter");
      await p.replace("再看看 README");
      await p.toast("已送出");
      await p.until("document.querySelector('.who .pulse')", "the agent to take the first");
      equal(await p.box(), "再看看 README");
      deepEqual(await bench.heard("discount", 1), [ALL]);
    },
    { bench: { pace: 500 }, before: `const real = fetch; window.fetch = async (url, how) => { if (/"do":"send"/.test(how?.body ?? "")) await new Promise((done) => setTimeout(done, 500)); return real(url, how); };` },
  );

  flow("a session that cannot be reached gets a copy button", async (p, bench) => {
    await p.go("password");
    equal(await p.js("document.querySelector('.send').getAttribute('aria-label')"), "复制");
    await p.replace("再检查一遍");
    await p.press("Enter");
    await p.toast("已复制");
    equal(await p.copied(), "再检查一遍");
    deepEqual(await bench.heard("password"), []);
    await p.go("round");
    deepEqual([await p.count(".pick"), await p.ghost()], [2, ""], "several suggestions become choices");
    await p.click(".pick");
    await p.until("document.activeElement.id === 'say'", "the box");
    equal(await p.box(), "补上 0.005 的测试", "a choice fills the line and waits");
    equal(await p.copied(), "再检查一遍");
    await p.press("Enter");
    await p.until("window.COPIED === '补上 0.005 的测试'", "the copy");
  });

  flow("a word while it works joins the first request", async (p, bench) => {
    await p.focus();
    await p.press("Enter");
    await p.until("document.querySelector('.hole .go:disabled')", "the work");
    await p.type("顺便把常量提出来");
    await p.press("Enter");
    await p.until("document.querySelectorAll('.turn.mine').length === 2", "both messages");
    await p.until("!document.querySelector('.hole, .tag')", "the first request to finish all the same");
    const said = (await bench.see("discount")).turns.filter((t) => t[2]).map((t) => t[1]);
    deepEqual(said, [ALL, "顺便把常量提出来"]);
  }, { bench: { pace: 500 } });

  flow("stop ends the work after this step, and the agent still listens", async (p, bench) => {
    await p.go("queue");
    ok(await p.has(".who .pulse"));
    await p.click(STOP);
    await p.toast("这一步做完就停");
    await p.until("!document.querySelector('.who .pulse')", "the end");
    equal(await p.has(STOP), false);
    equal((await bench.see("queue")).running, false);
    await p.replace("继续压测");
    await p.press("Enter");
    await p.until("document.querySelector('.who .pulse')", "the agent to go on");
  });

  flow("the board shows the plan, opens a block in place, and is answered in one line", async (p) => {
    await p.go("queue");
    equal(await p.open(), 3);
    equal(await p.text("h1"), "前四步做完了，正在压测。");
    equal(await p.box(), "跑测试确认第 4 步，说说 npm run test:load 为什么一直失败，恢复 cron_test.rs");
    deepEqual([await p.count(".name.step"), await p.count(".step.later"), await p.count(".job.wait"), await p.count(".job.now")], [6, 1, 1, 1]);
    match(await p.js("document.querySelector('.num .track').dataset.tip"), /^来自 cargo test/);
    match(await p.text(".seen"), /^\d\d:\d\d$/);

    await p.click(".job", 7);
    await p.until("document.querySelector('.part')", "the block");
    match(await p.text(".part h2"), /^加上重试|^搬走旧任务/);
    ok((await p.count(".part .lane")) >= 3);
    deepEqual([await p.count(".part .hole"), await p.count(".part .tag")], [0, 0], "it is not judged again");
    await p.click(".job", 7);
    equal(await p.has(".part"), false);

    await p.focus();
    await p.press("Enter");
    await p.until("!document.querySelector('.hole, .tag, .job.wait, .step.later') && /六步都做完了/.test(document.querySelector('h1').innerText)", "all of it");
    equal(await p.text(".num .val"), "1,248");
  });

  flow("another number starts as a sentence and becomes a row", async (p) => {
    await p.go("queue");
    const rows = await p.count(".num");
    await p.click(".lane.more button");
    await p.until("document.activeElement.id === 'say' && document.querySelector('#say').value.endsWith('：')", "the start of the sentence");
    await p.type("P95 延迟");
    await p.press("Enter");
    await p.until(`document.querySelectorAll('.num').length === ${rows + 1}`, "the row");
    match(await p.js("[...document.querySelectorAll('.num')].at(-1).innerText"), /P95 延迟/);
  });

  flow("setting aside can be undone, and the pull request still tells", async (p) => {
    await p.click(".hole .skip");
    await p.until("document.querySelector('.hole.set')", "the block set aside");
    equal(await p.text(".hole.set"), "已忽略");
    await p.toast("已忽略");
    await p.undo();
    await p.until("!document.querySelector('.hole.set') && document.querySelector('.hole')", "undo");
    await p.click(".hole .skip");
    await p.until("document.querySelector('.hole.set')", "the block set aside again");
    await p.click(".hole.set .go");
    await p.until("!document.querySelector('.hole.set')", "undo on the row itself");
    await p.click("#f-\\.github\\/workflows\\/ci\\.yml .btn:last-child");
    await p.until("document.querySelectorAll('.tag').length === 1", "the change to be kept");
    await p.js(`${PR}.click()`);
    await p.until("window.COPIED", "the text");
    const text = await p.copied();
    match(text, /ci\.yml.*已确认/);
    match(text, /npm test/);
    ok(!/\[[A-Z_]+_\d+\]|acme-local|demo-token|northwind/.test(text), "no value and no stand-in in it");
  });

  flow("the claim, a row and a key each lead to the evidence", async (p) => {
    const card = "#f-src\\/billing\\/discount\\.rs";
    await p.click(`${card} .path`);
    equal(await p.has(`${card} .diff`), false);
    await p.click("[data-file='src/billing/discount.rs'] .tag");
    await p.until("document.activeElement.classList.contains('path')", "the card");
    ok(await p.has(`${card} .diff .mark`));
    await p.js("document.querySelector('h1 .mark').focus()");
    await p.press("Enter");
    equal(await p.js("document.activeElement.dataset.open"), await p.js("document.querySelector('.hole .go').dataset.open"));
    await p.press("/");
    equal(await p.js("document.activeElement.id"), "say");
    equal(await p.box(), ALL);

    await p.js("document.activeElement.blur()");
    const seen = [];
    for (const key of ["j", "j", "j", "j", "k"]) {
      await p.press(key);
      seen.push(await p.js("document.activeElement.dataset.open.split(/[:/]/).at(-1)"));
    }
    deepEqual(seen, ["js test|test|web", "discount.rs", "ci.yml", "ci.yml", "discount.rs"]);
    await p.js("document.querySelector('.hole .go').focus({ focusVisible: true })");
    await p.until("document.querySelector('.tip.on')?.textContent === '失败后改过 InvoiceTable.tsx，没有再跑'", "the reason, for the keyboard too");
  });

  flow("a command holdback does not know is a question for the user", async (p) => {
    await p.go("refund");
    match(await p.text(".tag"), /是测试？/);
    deepEqual([await p.has("h1 .mark"), await p.box()], [false, ""], "it asks nothing of the agent");
    await p.click(".tag button[aria-label='是']");
    await p.until("!document.querySelector('.tag') && document.querySelector('.dot.pass.last')", "yes");
    await p.undo();
    await p.until("document.querySelector('.tag')", "undo");
    await p.click(".tag button[aria-label='不是']");
    await p.until("document.querySelector('.hole')", "no");
    match(await p.text(".hole"), /跑一遍/);
    ok(await p.has("h1 .mark"), "so the claim has nothing behind it");
    match(await p.box(), /跑.*测试/);
  });

  flow("a large session fits, and every file can be opened up", async (p) => {
    await p.go("split");
    ok((await p.js("document.querySelector('.tape').getBoundingClientRect().bottom")) < 520);
    const files = (await p.count("[data-file]"));
    await p.click(".name.soft");
    ok((await p.count("[data-file]")) >= 17 && files < 5);
    ok((await p.count(".file")) >= 17);
    await p.click(".name.soft");
    equal(await p.count(".file"), 2);
    await p.focus();
    await p.press("Enter");
    await p.until("!document.querySelector('.hole, .tag')", "all three");
  });

  flow("rows and sessions keep their places while you look", async (p) => {
    const order = () => p.js("[...document.querySelectorAll('.tape .name, .ses')].map((e) => e.title || e.innerText).join()");
    const was = await order();
    await p.focus();
    await p.press("Enter");
    await p.until("!document.querySelector('.hole, .tag')", "the work");
    equal(await order(), was);
  });

  flow("steps that nobody can read are drawn as missing", async (p, bench) => {
    await bench.spoil("discount", 6);
    await p.until("document.querySelector('.gap')", "the gap");
    equal(await p.text(".gap"), "6 步读不出");
    ok(await p.has("h1 .mark.dash"), "the claim is unconfirmed, not wrong");
  });

  flow("what stays here is covered until you press, and crosses only when you let it", async (p, bench) => {
    const real = () => p.js("/acme-local-only|demo-token|Mina Okafor|northwind/.test(document.documentElement.outerHTML)");
    await p.click(".keys");
    await p.until("document.querySelectorAll('.wall .held').length === 4", "the wall");
    equal(await p.js("document.activeElement.tagName"), "H1", "the keyboard goes on here");
    equal(await real(), false, "no value is in the page");

    const [x, y] = await p.js("(() => { const r = document.querySelector('.held').getBoundingClientRect(); return [r.left + 20, r.top + 10]; })()");
    const mouse = (type) => p.cdp("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1, pointerType: "mouse" });
    await mouse("mousePressed");
    await p.until("document.querySelector('.held.peek')?.innerText === 'acme-local-only'", "the value while pressed");
    await mouse("mouseReleased");
    equal(await p.has(".held.peek"), false);
    equal(await real(), false, "and none is left behind");
    await p.js("document.querySelectorAll('.held')[1].focus()");
    await p.cdp("Input.dispatchKeyEvent", { type: "keyDown", key: " ", code: "Space", windowsVirtualKeyCode: 32 });
    await p.until("document.querySelector('.held.peek')?.innerText.startsWith('demo-token')", "the keyboard can look too");
    await p.js("document.activeElement.blur()");
    equal(await p.has(".held.peek"), false, "leaving covers it");

    await p.click(".wall .switch", 3);
    await p.until("document.querySelectorAll('.wire.go2').length === 1 && document.querySelector('.past2')", "one through");
    await p.toast("agent 现在能看到它了");
    await p.undo();
    await p.until("!document.querySelector('.wire.go2')", "and back");
    equal(await real(), false);

    await p.click(".sets .switch[aria-label='姓名、地址']");
    await p.until("document.querySelector(\".sets .switch[aria-label='姓名、地址']\").getAttribute('aria-checked') === 'false'", "a kind let through");
    for (const client of ["Claude Code", "OpenCode"]) {
      await p.click(`.sets .switch[aria-label='${client}']`);
      await p.until(`document.querySelector(".sets .switch[aria-label='${client}']")?.getAttribute('aria-checked') === 'false'`, client);
    }
    await p.until("document.querySelector('.keys.off')", "the open lock");
    await p.go("split");
    await p.until("document.querySelector('[data-kept] .btn')", "the offer");
    equal(await p.text("[data-kept] .btn"), "开启");
    await p.click("[data-kept] .btn");
    await p.until("document.querySelector('.sets')", "the page");
    await p.click(".sets .switch[aria-label='Claude Code']");
    await p.toast("下个会话起生效");
    await p.go("split");
    await p.until("document.querySelector('[data-kept] .state')?.innerText === '下个会话起'", "nothing is claimed for the past");
    equal(await p.count("[data-kept] .kept"), 0);
  });

  flow("light, dark, the system's choice, and both languages", async (p) => {
    await p.click(".drop .btn");
    await p.click(".menu [aria-label='深色']");
    await p.until("document.documentElement.dataset.theme === 'dark'", "the dark page");
    equal(await p.has(".menu"), true);
    await p.js(`["浅色", "深色", "跟随系统"].forEach((name) => document.querySelector(".menu [aria-label='" + name + "']").click())`);
    await p.until("document.documentElement.dataset.theme === 'light'", "the last of three quick choices");
    await sleep(400);
    equal(await p.js("document.documentElement.dataset.theme"), "light");
    await p.media({ "prefers-color-scheme": "dark" });
    await p.until("document.documentElement.dataset.theme === 'dark'", "the system's change");
    await p.click(".menu [aria-label='English']");
    await p.until("document.querySelector('.hole')?.innerText.includes('Rerun')", "English");
    equal(await p.js("document.documentElement.lang"), "en");
    ok((await p.js("document.querySelector('.menu a.docs').href")).endsWith("/holdback/en/"), "the documentation in English");
    await p.press("Escape");
    equal(await p.has(".menu"), false);
    equal(await p.js("document.activeElement.getAttribute('aria-label')"), "Appearance, language and help", "the focus returns");
    await p.cdp("Page.reload");
    await p.until("document.documentElement.lang === 'en' && document.querySelector('.hole')", "the choice after a reload");
  });

  flow("the key of this start is not left in the address, and a stranger's tab shows nothing", async (p, bench) => {
    equal(await p.js("location.href.includes('token')"), false);
    await p.cdp("Page.reload");
    await p.until("document.querySelector('.hole')", "a reload still works");
    const other = await chrome.page(await p.js("location.href"));
    await other.until("document.querySelector('h1')", "the other tab");
    equal(await other.js("document.querySelector('h1').innerText"), "请重新打开 holdback");
    equal(await other.js("/discount|npm test/.test(document.body.innerText)"), false);
    await other.close();
  });

  flow(
    "a project without sessions offers the example, and closing it returns",
    async (p) => {
      equal(await p.text("h1"), "还没有会话");
      equal(await p.js("document.title"), "holdback");
      await p.click(".btn.main");
      await p.until("document.querySelector('.hole')", "the example", 20_000);
      equal(await p.open(), 3);
      await p.click(".chip");
      await p.until("document.querySelector('.empty')", "the way back");
    },
    { bench: { args: ["watch"] } },
  );

  flow(
    "on a phone the list opens over the page, and the board can be answered",
    async (p) => {
      equal(await p.js("getComputedStyle(document.querySelector('.rail')).display"), "none");
      await p.click(".cur");
      ok(await p.has(".rail.open"));
      await p.go("queue");
      equal(await p.has(".rail.open"), false);
      ok(await p.js("document.documentElement.scrollWidth <= innerWidth"));
      await p.focus();
      await p.press("Enter");
      await p.until("!document.querySelector('.hole, .tag')", "the answer");
    },
    { width: 390, height: 844 },
  );

  flow(
    "beside an editor, rows stay on one line and the first change is above the box",
    async (p) => {
      ok(await p.js("document.querySelector('.lane').getBoundingClientRect().height < 50"));
      ok(await p.js("document.documentElement.scrollWidth <= innerWidth"));
      ok(await p.js("document.querySelector('.file').getBoundingClientRect().top < document.querySelector('.dock .next').getBoundingClientRect().top - 100"));
      equal(await p.count(".drop"), 1);
      await p.size(1280, 860);
      await p.until("document.querySelector('.brand .drop')", "the buttons to move to the list");
      equal(await p.count(".drop"), 1);
    },
    { width: 755, height: 900 },
  );

  /** Notes every motion of the page: what it moves, and after how many ms it is over. */
  const WATCH = `window.MOVES = {};
    (function look() {
      for (const a of document.getAnimations()) {
        const { delay, duration, iterations } = a.effect.getTiming();
        const what = a.animationName ?? a.transitionProperty ?? "script";
        const by = a.effect.getKeyframes().flatMap((k) => Object.keys(k)).filter((k) => !/^(offset|easing|composite|computedOffset)$/.test(k));
        MOVES[what] = { ms: Math.max(MOVES[what]?.ms ?? 0, iterations === Infinity ? -1 : delay + duration * iterations), by: [...new Set(by)].sort().join(" ") };
      }
      requestAnimationFrame(look);
    })();`;

  flow(
    "motion is short, costs nothing while it goes on, and leaves nothing behind",
    async (p, bench) => {
      const tops = () => p.js("[...document.querySelectorAll('.lane')].map((e) => e.getBoundingClientRect().top)");
      await p.until("MOVES.wipe && !document.querySelector('.new')", "the first picture");
      const [rows, claim] = [await tops(), await p.text("h1")];
      await bench.ran("discount", "cd web && npm test", 0, "      Tests  4 passed (4)", claim);
      await p.until("MOVES.shut && !document.querySelector('.hole')", "the missing run to turn green and go");
      ok(await p.js("MOVES.rub && MOVES.left && MOVES.scale"), "the claim holds, and the picture makes room for a new mark");
      deepEqual([await p.has(".gone"), await p.text("h1")], [false, claim]);
      deepEqual(await tops(), rows, "no row moved");
      await p.focus();
      await p.press("Enter");
      await p.until("MOVES.lift && !document.querySelector('.tag, .sent')", "the words on their way, and the work");
      await p.click(".drop .btn");
      await p.click(".menu [aria-label='深色']");
      await p.until("document.documentElement.dataset.theme === 'dark'", "the dark page");
      await p.press("Escape");
      await p.go("queue");
      await p.click(".job", 7);
      await p.until("document.querySelector('.part')", "a block");
      await p.go("split");
      await p.click(".file .btn:last-child", 1);
      await p.toast("已忽略");
      await p.undo();
      await sleep(400);
      // The sign for what takes long waits before it comes, and is not a motion.
      const moves = Object.entries(await p.js("MOVES")).filter(([what]) => what !== "rest");
      deepEqual(moves.filter(([, m]) => m.ms > 300).map(([what, m]) => [what, m.ms]), []);
      // The browser turns, moves and fades a box by itself. Anything else would keep the page busy.
      deepEqual(moves.filter(([, m]) => m.ms < 0 && !/^((opacity|rotate|scale|translate) ?)+$/.test(m.by)).map(([what, m]) => [what, m.by]), []);
      equal(await p.count(".gone, .sent"), 0);

      await p.js("MOVES = {}; 0");
      await p.go("discount");
      await sleep(400);
      deepEqual(await p.js("Object.keys(MOVES).filter((k) => /^(wipe|pen|left|width|scale|shut)$/.test(k))"), [], "another session is simply there");
    },
    { bench: { pace: 450 }, before: WATCH },
  );

  flow("nothing moves for those who asked for no motion", async (p) => {
    await p.media({ "prefers-reduced-motion": "reduce" });
    await p.go("split");
    await p.go("discount");
    equal(await p.js("document.getAnimations().filter((a) => (a.effect.getTiming().duration || 0) > 1).length"), 0);
  });
});
