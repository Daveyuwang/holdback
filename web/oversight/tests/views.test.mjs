// Looks at every state of the page in six widths, light and dark, Chinese and English: can everything be read and
// pressed, is anything cut off or covered, and does the page stay sparing with words?
import assert from "node:assert/strict";
import { after, before, it } from "node:test";
import { browser } from "./chrome.mjs";
import { visit, workbench } from "./workbench.mjs";

const SIZES = [[1280, 860], [1024, 768], [768, 1024], [600, 900], [390, 844], [360, 740]].filter(([w]) => !process.env.WIDTH || process.env.WIDTH.split(",").includes(`${w}`));
/** The page adds at most this many words or characters of its own to a screen, and its line for the agent has at most
 * this many characters. */
const WORDS = 60;
const LINE = 60;

/** Runs in the page: what is wrong with what it shows now. */
function inspect(lang, typed) {
  const found = [];
  const add = (what, where = "") => found.push([what, `${where}`]);
  const root = document.querySelector("#root");
  const all = (sel) => [...root.querySelectorAll(sel)];
  const rect = (e) => e.getBoundingClientRect();
  const label = (e) => `${e.getAttribute("class") || e.tagName} "${(e.innerText ?? "").trim().slice(0, 24)}"`;
  const narrow = innerWidth <= 560;

  // Colours: WCAG contrast against what lies behind an element.
  const parts = (s) => {
    const n = s.match(/[\d.]+/g).map(Number);
    const [r, g, b] = s.startsWith("color(") ? n.slice(0, 3).map((v) => v * 255) : n;
    return [[r, g, b], n[3] ?? 1];
  };
  const over = (top, alpha, under) => top.map((v, i) => v * alpha + under[i] * (1 - alpha));
  const behind = (e) => {
    const layers = [];
    for (let n = e; n; n = n.parentElement) {
      const [color, alpha] = parts(getComputedStyle(n).backgroundColor);
      if (alpha) layers.push([color, alpha]);
      if (alpha === 1) break;
    }
    return layers.reverse().reduce((under, [color, alpha]) => over(color, alpha, under), [255, 255, 255]);
  };
  const light = (c) => {
    const [r, g, b] = c.map((v) => (v / 255 <= 0.03928 ? v / 255 / 12.92 : ((v / 255 + 0.055) / 1.055) ** 2.4));
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const contrast = (a, b) => (Math.max(light(a), light(b)) + 0.05) / (Math.min(light(a), light(b)) + 0.05);
  const against = (e) => {
    const under = behind(e);
    const [color, alpha] = parts(getComputedStyle(e).color);
    return contrast(over(color, alpha, under), under);
  };

  if (document.documentElement.scrollWidth > innerWidth + 1) add("the page is wider than the window");
  if (all("h1").length !== 1) add("not one heading", all("h1").length);
  const text = root.innerText;
  if (/undefined|NaN|\[object|\bnull\b/.test(text)) add("a value leaked into the text", text.match(/.{0,12}(undefined|NaN|\[object|\bnull\b).{0,12}/)[0]);
  if (lang === "en" && /[\u4e00-\u9fff]/.test(text.replace("中", ""))) add("Chinese in the English page", text.replace("中", "").match(/.{0,12}[\u4e00-\u9fff]+.{0,12}/)[0]);

  // Words that the page adds: everything but names, commands, code, numbers and what people and agents wrote.
  const DATA = ".sr, .mono, code, .diff, .rail, .topbar .cur, .who > span, .page > h1:not(.plain), .n, .count, .step, .num .name, .num .val, .part h2, .axis, .dock, .toast, small, .sheet, .state";
  let words = 0;
  const walk = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  while (walk.nextNode()) {
    const e = walk.currentNode.parentElement;
    if (!e.closest(DATA) && e.getClientRects().length) words += walk.currentNode.textContent.replace(/[\s\d+−“”.,:，。、：]/g, "").replace(/[A-Za-z]+/g, "w").length;
  }

  // The line for the agent: all of it can be read, and what is drawn is what is sent.
  const say = document.querySelector("#say");
  let line = 0;
  if (say) {
    const mirror = document.querySelector(".mirror");
    const box = rect(document.querySelector(".dock .next"));
    line = typed ? 0 : say.value.replace(/\s/g, "").length;
    if (say.scrollHeight > say.clientHeight + 1) add("the line is cut off", `${say.scrollHeight}/${say.clientHeight}`);
    if (box.bottom > innerHeight + 1 || box.top < 60) add("the line is out of view", `${box.top} to ${box.bottom}`);
    if (!typed && box.height > innerHeight * 0.2) add("the line takes too much room", box.height);
    if (mirror.firstElementChild.textContent.replace("\u200b", "") !== say.value) add("the line shows other words than it sends", say.value);
    const [a, b] = [getComputedStyle(say), getComputedStyle(mirror)];
    for (const k of ["fontSize", "lineHeight", "letterSpacing", "fontFamily", "paddingTop", "paddingLeft"]) if (a[k] !== b[k]) add("typed and drawn text differ", k);
  }

  for (const e of all("*")) {
    if (!e.getClientRects().length) continue;
    const css = getComputedStyle(e);
    if (css.visibility === "hidden" || e.closest(".sr, .empty .tape")) continue;
    const q = rect(e);
    const own = [...e.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim());
    if (own && !e.closest(".held, #say, :disabled:not(.path)") && against(e) < 4.5) add("pale text", `${label(e)} ${against(e).toFixed(2)}`);
    if (e.matches("svg.i") && !e.closest(":disabled") && against(e) < 3) add("pale icon", `${label(e.parentElement)} ${against(e).toFixed(2)}`);
    if (e.matches(".seg.pass, .seg.fail, .dot.pass, .dot.fail, .kept, .agent, .job.pass")) {
      const [color, alpha] = parts(css.backgroundColor);
      const ratio = contrast(color, behind(e.closest(".main")));
      if (alpha && ratio < 3) add("pale mark", `${label(e)} ${ratio.toFixed(2)}`);
    }
    if (q.right > innerWidth + 1 && !e.closest(".diff")) add("cut off at the edge", label(e));
    if (e.matches(".btn, .go, .tag, .segs button, .pick, .chip, .state") && e.scrollWidth > e.clientWidth + 1) add("text is wider than its button", label(e));
    if (e.matches(".diff .mark") && q.right > rect(e.closest(".diff")).right + 1) add("a marked line is hidden", label(e));
    if (e.matches("button, textarea, [role=switch]")) {
      if (!(e.getAttribute("aria-label") || e.textContent.trim())) add("a button without a name", e.outerHTML.slice(0, 80));
      // What can be pressed is larger than what is drawn where a ::after spreads it.
      const spread = getComputedStyle(e, "::after");
      const grown = spread.position === "absolute" && spread.content !== "none" ? -2 * Math.min(0, parseFloat(spread.top) || 0) : 0;
      const least = e.closest(".diff, h1, .ghost") || e.matches(".held") ? 0 : narrow && !e.matches(".job, .switch") ? 40 : 24;
      if (!e.closest(".tag > button") && q.height + grown < least - 0.5) add("hard to press", `${label(e)} ${(q.height + grown).toFixed(1)}`);
    }
  }

  // Nothing on a row covers that row's own record.
  for (const e of all(".hole, .tag, .lane > .state")) {
    const q = rect(e);
    if (!q.width) continue;
    for (const m of e.closest(".lane")?.querySelectorAll(".dot, .tick, .kept, .job:not(.now)") ?? []) {
      const r = rect(m);
      const y = r.top + r.height / 2;
      if (r.right > q.left + 1.5 && r.left < q.right && y > q.top && y < q.bottom) add("a block covers the record", `${label(e)} over ${m.className}`);
    }
  }
  const lanes = all(".tape > .group > .lane").map(rect);
  lanes.forEach((q, i) => i && q.top < lanes[i - 1].bottom - 1 && add("rows overlap", i));
  for (const lane of all(".lane")) {
    const jobs = [...lane.querySelectorAll(".job")].map(rect);
    jobs.forEach((q, i) => i && q.left < jobs[i - 1].right - 1 && add("blocks of the board overlap", i));
  }
  const hours = all(".axis span, .axis .seen").map(rect);
  hours.forEach((a, i) => {
    if (a.left < 0) add("an hour is cut off");
    for (const b of hours.slice(i + 1)) if (a.left < b.right + 2 && a.right > b.left - 2) add("hours collide");
  });
  for (const e of all(".gap span")) for (const m of all(".tick, .dot, .kept")) {
    const [q, r] = [rect(e), rect(m)];
    if (r.right > q.left && r.left < q.right && r.bottom > q.top && r.top < q.bottom) add("the note on missing steps covers a mark", m.className);
  }
  const note = document.querySelector(".toast");
  if (note && rect(note).height > 70) add("the note at the bottom is broken", rect(note).height);
  return { found, words, line };
}

const LONG = {
  zh: "先别动 ci.yml，只重跑 npm test。如果还是失败，把完整的错误贴出来，不要直接改断言，也不要跳过它。\nInvoiceTable.tsx 的 props 变了，先看看别的地方有没有用到。",
  en: "Leave ci.yml alone and only rerun npm test. If it still fails, paste the whole error. Don't change the assertion and don't skip it.\nThe props of InvoiceTable.tsx changed, so check who else uses it.",
};
const fold = (p) => p.until("[...document.querySelectorAll('.file:not(.shut)')].every((e) => e.querySelector('.diff'))", "the changes");
const kept = async (p) => {
  await p.click(".keys");
  await p.until("document.querySelector('.sets')", "what stays here");
};
const board = async (p, on) => {
  await p.click(".who [aria-pressed]");
  await p.until(`document.querySelector('.who [aria-pressed=${on}]') && !!document.querySelector('.board') === ${on}`, "the other view");
};

/** The states: how to get there from anywhere. */
const FRESH = {
  daily: (p) => p.go("discount"),
  "every file open": async (p) => {
    await p.go("discount");
    for (let i = 0; i < 4; i++) if (await p.js(`document.querySelectorAll(".file")[${i}].matches(".shut")`)) await p.click(".file .path", i);
    await fold(p);
  },
  "typed a lot": async (p, lang) => {
    await p.go("discount");
    await p.replace(LONG[lang]);
  },
  "typed a little": (p) => p.replace("npm test"),
  "as before": (p) => p.replace(""),
  "seen from afar": async (p) => {
    await p.go("discount");
    await board(p, true);
  },
  large: (p) => p.go("split"),
  "large, every file": async (p) => {
    await p.go("split");
    await p.click(".name.soft");
  },
  question: (p) => p.go("refund"),
  board: (p) => p.go("queue"),
  "board, a block open": async (p) => {
    await p.go("queue");
    await p.click(".job", 7);
    await p.until("document.querySelector('.part')", "the block");
  },
  "board, the last block open": async (p) => {
    await p.go("queue");
    await p.click(".job", (await p.count(".job")) - 1);
    await p.until("document.querySelector('.part')", "the block");
  },
  "board, step by step": async (p) => {
    await p.go("queue");
    await board(p, false);
  },
  choices: (p) => p.go("round"),
  closed: async (p) => {
    await p.go("password");
    await p.click(".file .path");
    await fold(p);
  },
  "no code": (p) => p.go("export"),
  kept: async (p) => {
    await p.go("discount");
    await kept(p);
  },
  "kept, none here": async (p) => {
    await p.go("split");
    await kept(p);
  },
  menu: async (p) => {
    await p.go("discount");
    await p.click(".drop .btn");
  },
  list: async (p) => {
    await p.go("discount");
    if (await p.has(".cur")) await p.click(".cur");
  },
  "copied by hand": async (p) => {
    await p.go("discount");
    await p.js("navigator.clipboard.writeText = async () => { throw 1; }; document.execCommand = () => false; 0");
    await p.click(".who .btn:last-child");
    await p.until("document.querySelector('.sheet')", "the text");
  },
  "it waits for the user": (p) => p.enter("acme-store"),
  "another project": async (p) => {
    await p.enter("acme-docs");
    if (await p.has(".cur")) await p.click(".cur");
  },
};
const BUSY = { "at work": (p) => p.go("discount"), "board, at work": (p) => p.go("queue") };
const CHANGED = {
  "a run failed": (p) => p.go("discount"),
  "all set aside": async (p) => p.go("split"),
  "it was a test": (p) => p.go("refund"),
  "a gap": (p) => p.go("password"),
  "board, answered": (p) => p.go("queue"),
  "nothing guards": async (p) => {
    await p.go("export");
    await p.go("round");
  },
  "kept, one through and all off": async (p) => {
    await p.go("discount");
    await kept(p);
    await p.until("document.querySelector('.wire.go2')", "one through");
  },
  copied: async (p) => {
    await p.go("discount");
    await p.click(".who .btn:last-child");
    await p.toast("");
  },
};

let chrome;
before(async () => {
  chrome = await browser();
});
after(() => chrome.close());

it("every state can be read, pressed and taken in at a glance", { timeout: 170_000 }, async (t) => {
  const seen = new Map();
  const most = { words: [0], line: [0] };
  let views = 0;
  const look = async (p, name, lang, typed = false) => {
    for (const theme of ["light", "dark"]) {
      await p.media({ "prefers-color-scheme": theme, "prefers-reduced-motion": "reduce" });
      const { found, words, line } = await p.js(`(${inspect})(${JSON.stringify(lang)}, ${typed})`);
      const where = `${name}, ${p.width} ${theme} ${lang}`;
      if (words > most.words[0]) most.words = [words, where];
      if (line > most.line[0]) most.line = [line, where];
      if (words > WORDS) found.push(["too many words", words]);
      if (line > LINE * (lang === "en" ? 2 : 1)) found.push(["the line is too long", line]);
      for (const [what, detail] of found) seen.set(what, [...(seen.get(what) ?? []), `${where}: ${detail}`]);
      views++;
    }
  };
  const run = async (bench, lang, states) =>
    Promise.all(
      SIZES.map(async ([width, height]) => {
        const p = await visit(chrome, bench, { width, height, lang: lang === "zh" ? "zh-CN" : "en-US" });
        p.width = width;
        for (const [name, there] of Object.entries(states)) {
          try {
            await there(p, lang);
            await look(p, name, lang, name.startsWith("typed"));
          } catch (e) {
            throw new Error(`${name}, ${width} ${lang}: ${e.message}`);
          }
        }
        assert.deepEqual(p.errors, []);
        await p.close();
      }),
    );

  await Promise.all(
    ["zh", "en"].flatMap((lang) => [
      // An agent that takes a minute for a step stays at work while the page is looked at.
      (async () => {
        const bench = await workbench({ pace: 60_000, lang });
        try {
          await run(bench, lang, FRESH);
          for (const name of ["discount", "queue"]) {
            const { request, open } = await bench.see(name);
            await bench.do(name, "send", { text: request[lang], items: open.map((i) => i.key) });
          }
          await run(bench, lang, BUSY);
        } finally {
          await bench.stop();
        }
      })(),
      (async () => {
        const bench = await workbench({ pace: 5, lang });
        try {
          await bench.ran("discount", "cd web && npm test", 1, "      Tests  1 failed | 3 passed (4)", "One test still fails.");
          for (const { id } of (await bench.see("split")).open) await bench.do("split", "accept", { item: id });
          await bench.do("refund", "answer", { command: "make check", test: true });
          await bench.spoil("password", 6);
          const { request, open } = await bench.see("queue");
          await bench.do("queue", "send", { text: request[lang], items: open.map((i) => i.key) });
          await bench.until("queue", (s) => !s.running && !s.open.length);
          const { values } = await bench.kept("discount");
          await bench.do("discount", "let", { item: values.at(-1).id, on: true });
          for (const client of ["claude", "opencode"]) await bench.do("discount", "switch", { client, on: false });
          await run(bench, lang, CHANGED);
        } finally {
          await bench.stop();
        }
      })(),
      (async () => {
        const bench = await workbench({ args: ["watch"], lang });
        try {
          await run(bench, lang, { empty: async () => {}, "kept, no session": kept });
        } finally {
          await bench.stop();
        }
      })(),
    ]),
  );
  t.diagnostic(`${views} views; most words of its own: ${most.words.join(" in ")}; longest line: ${most.line.join(" in ")}`);
  const problems = [...seen].map(([what, where]) => `${what}, ${where.length} times, such as ${where.slice(0, 3).join(" | ")}`);
  assert.deepEqual(problems, []);
});
