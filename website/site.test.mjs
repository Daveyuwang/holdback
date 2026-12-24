// Reads the built site as a visitor does, in the Chrome that is installed here: node --test website/site.test.mjs
import assert from "node:assert/strict";
import { existsSync, readFileSync, statSync } from "node:fs";
import { createServer } from "node:http";
import { extname, join } from "node:path";
import { after, before, test } from "node:test";
import { browser, sleep } from "../web/oversight/tests/chrome.mjs";

const DIST = join(import.meta.dirname, "dist");
const KINDS = { ".html": "text/html; charset=utf-8", ".css": "text/css", ".js": "text/javascript", ".json": "application/json", ".svg": "image/svg+xml", ".md": "text/plain; charset=utf-8" };
/** The pretend agent of the example takes no time here. */
const FAST = "{ const wait = setTimeout; window.setTimeout = (f, ms, ...more) => wait(f, ms / 15, ...more); }";
const FRAME = 'document.querySelector(".live iframe").contentDocument';

let site;
let chrome;
let server;
before(async () => {
  assert.ok(existsSync(join(DIST, "demo/index.html")), "build the program and then the site: uv run website/build.py");
  // The site stands in a folder of its host, as on GitHub Pages.
  server = createServer((asked, answer) => {
    let file = join(DIST, decodeURIComponent(new URL(asked.url, "http://x").pathname).replace(/^\/holdback\//, ""));
    if (existsSync(file) && statSync(file).isDirectory()) file = join(file, "index.html");
    const there = existsSync(file);
    answer.writeHead(there ? 200 : 404, { "content-type": KINDS[extname(there ? file : ".html")] ?? "application/octet-stream" }).end(readFileSync(there ? file : join(DIST, "404.html")));
  });
  await new Promise((ready) => server.listen(0, "127.0.0.1", ready));
  site = `http://127.0.0.1:${server.address().port}/holdback/`;
  chrome = await browser();
});
after(async () => {
  await chrome?.close();
  server?.close();
});

/** Opens a page of the site and waits until its script has run. */
async function open(path, options = {}) {
  const page = await chrome.page(site + path, { width: 1280, height: 900, lang: "en", ...options });
  await page.until('document.readyState === "complete" && document.querySelector(".copy, h1")', path);
  return page;
}
const click = (page, selector) => page.js(`document.querySelector(${JSON.stringify(selector)}).click()`);

test("every page fits a phone and a wide window, and no link leads nowhere", async () => {
  const pages = readFileSync(join(DIST, "sitemap.txt"), "utf8").trim().split("\n").map((url) => url.split("/holdback/")[1]);
  assert.ok(pages.length > 40, `${pages.length} pages`);
  const ids = {};
  const links = new Map();
  const left = [...pages];
  const read = async () => {
    const page = await open("404.html");
    for (let path; (path = left.shift()); ) {
      await page.cdp("Page.navigate", { url: site + path });
      await page.until(`location.href === ${JSON.stringify(site + path)} && document.readyState === "complete"`, path);
      for (const [width, height] of [[390, 844], [1440, 900]]) {
        await page.size(width, height);
        assert.equal(await page.js("document.documentElement.scrollWidth - innerWidth"), 0, `${path} is wider than a window of ${width}`);
      }
      const seen = await page.js('({ h1: document.querySelectorAll("h1").length, lang: document.documentElement.lang, ids: [...document.querySelectorAll("[id]")].map((e) => e.id), links: [...document.querySelectorAll("[href], [src]")].map((e) => e.href || e.src) })');
      assert.equal(seen.h1, 1, `the titles of ${path}`);
      assert.equal(seen.lang, path.startsWith("zh/") ? "zh-CN" : "en");
      ids[path] = seen.ids;
      for (const link of seen.links) if (link.startsWith(site)) links.set(link.slice(site.length), path);
    }
    assert.deepEqual(page.errors, []);
    await page.close();
  };
  await Promise.all(Array.from({ length: 6 }, read));
  for (const [link, from] of links) {
    const [path, spot] = link.split("#");
    assert.ok(existsSync(join(DIST, path)), `${from || "the first page"} links to ${path}`);
    if (spot && path in ids) assert.ok(ids[path].includes(decodeURIComponent(spot)), `${from} links to ${link}`);
  }
});

test("the search finds a flag, and Enter opens its place", async () => {
  const page = await open("en/");
  await page.press("/");
  await page.until('document.querySelector("#find").open && document.activeElement.closest("#find")', "the search");
  await page.cdp("Input.insertText", { text: "--port" });
  await page.until('document.querySelector("#found [aria-selected=true] mark")', "what was found");
  const to = await page.js('document.querySelector("#found [aria-selected=true]").href');
  await page.press("Enter");
  await page.until(`location.href === ${JSON.stringify(to)} && document.readyState === "complete"`, to);
  await page.press("/");
  await page.until('document.querySelector("#find").open', "the search");
  await page.cdp("Input.insertText", { text: "nothing-has-this-name" });
  await page.until('!document.querySelector("#none").hidden', "that nothing was found");
  await page.press("Escape");
  await page.until('!document.querySelector("#find").open', "the page again");
  assert.deepEqual(page.errors, []);
});

test("the theme stays, and the other language opens at the same place", async () => {
  const page = await open("en/commands/#workbench");
  const paper = () => page.js("getComputedStyle(document.body).backgroundColor");
  const light = await paper();
  await click(page, "#theme");
  assert.notEqual(await paper(), light);
  const dark = await paper();
  await page.js("location.reload()");
  await sleep(100);
  await page.until('document.readyState === "complete" && document.querySelector("#theme")?.ariaPressed === "true"', "the dark page");
  assert.equal(await paper(), dark);
  await page.js('location.hash = "#" + document.querySelector("h2[id]").id');
  const spot = await page.js("location.hash");
  await click(page, "#language");
  await page.until(`location.pathname.endsWith("/zh/commands/") && location.hash === ${JSON.stringify(spot)} && document.querySelector(location.hash)`, "the same heading in Chinese");
  await page.cdp("Page.navigate", { url: site });
  await page.until('location.pathname.endsWith("/holdback/zh/")', "the language that was read last");
  assert.deepEqual(page.errors, []);
});

test("a command and a page can be copied", async () => {
  const page = await open("en/quickstart/");
  await click(page, ".code .copy");
  await page.until("window.COPIED", "a copy");
  assert.equal(await page.js("window.COPIED"), await page.js('document.querySelector(".code pre").textContent'));
  await click(page, "#markdown");
  await page.until('window.COPIED.startsWith("# ")', "the page as Markdown");
  assert.doesNotMatch(await page.js("window.COPIED"), /\]\((?!https:)/, "a link that works only on GitHub");
  assert.deepEqual(page.errors, []);
});

test("the menu on a phone opens, and Escape closes it", async () => {
  const page = await open("zh/review/", { width: 390, height: 844 });
  const shown = 'document.querySelector("#rail").checkVisibility({ visibilityProperty: true })';
  assert.equal(await page.js(shown), false);
  await click(page, "#open");
  await page.until(shown, "the menu");
  await page.press("Escape");
  await page.until(`!${shown}`, "the page again");
  assert.deepEqual(page.errors, []);
});

for (const [lang, width] of [["en", 1280], ["zh", 1280], ["en", 390]]) {
  test(`the example does all that it offers (${lang}, ${width})`, async () => {
    const page = await open(`${lang}/`, { width, height: 1300, before: FAST });
    const inside = (expression) => page.js(`((document) => ${expression})(${FRAME})`);
    const until = (expression, what) => page.until(`((document) => ${expression})(${FRAME})`, what);
    await until('document?.querySelector("#say")?.value', "the example");
    assert.equal(await page.js("document.activeElement.tagName"), "BODY", "the example took the keyboard");
    // Enter reaches it from the page around it.
    await page.press("Enter");
    await until('!document.querySelector(".ses[aria-current] .n")', "an end of the first session");
    const all = await inside('document.querySelectorAll(".ses").length');
    assert.equal(all, 7);
    for (let i = 0; i < all; i++) {
      const row = `document.querySelectorAll(".ses")[${i}]`;
      await inside(`${row}.click()`);
      await until(`${row}.getAttribute("aria-current") && document.querySelector(".main[aria-busy=false] h1")`, `session ${i}`);
      const yes = `document.querySelector('.main [data-open^="ask:"]')`;
      if (await inside(`!!${yes}`)) await inside(`${yes}.click()`);
      else if (await inside(`!!${row}.querySelector(".n")`)) {
        await until('document.querySelector("#say").value', `what session ${i} asks for`);
        await inside('document.querySelector("#say").focus()');
        await page.press("Enter");
      }
      await until(`!${row}.querySelector(".n")`, `an end of session ${i}`);
    }
    // The other projects are one click away, each with what is open there.
    const enter = async (name) => {
      await inside(`[...document.querySelectorAll(".others button")].find((b) => b.innerText.includes("${name}")).click()`);
      await until(`document.querySelector(".proj").innerText.includes("${name}") && document.querySelector(".main[aria-busy=false] h1")`, name);
    };
    await enter("acme-store");
    assert.ok(await inside('document.querySelector(".wants").innerText.includes("npm publish")'), "what the agent waits for");
    await enter("acme-docs");
    await until('document.querySelector("#say").value', "what is open there");
    await inside('document.querySelector("#say").focus()');
    await page.press("Enter");
    await until('!document.querySelector(".ses .n") && document.querySelector(".ses")', "an end there");
    await enter("acme-billing");
    await until('document.querySelectorAll(".others .n").length === 1', "the one that still waits");
    // A private value shows while it is held down.
    await inside('document.querySelectorAll(".ses")[2].click()');
    await inside('document.querySelector(".btn.keys").click()');
    await until('document.querySelector("button.held")', "what stays on this computer");
    const touch = (kind) => inside(`document.querySelector("button.held").dispatchEvent(new PointerEvent("pointer${kind}", { bubbles: true }))`);
    await touch("down");
    await until('document.querySelector("button.held").innerText', "a value");
    await touch("up");
    await until('!document.querySelector("button.held").innerText', "a covered value");
    assert.deepEqual(page.errors, []);
  });
}
