// The search, the theme, the copy buttons and the menu on a phone. Every page can be read without it.
const $ = (selector, from = document) => from.querySelector(selector);
const page = document.documentElement;
const root = document.body.dataset.root;

/* theme */
const night = matchMedia("(prefers-color-scheme: dark)");
const theme = $("#theme");
const dark = () => (page.dataset.theme ? page.dataset.theme === "dark" : night.matches);
const tell = () => {
  theme.setAttribute("aria-pressed", dark());
  document.dispatchEvent(new Event("theme"));
};
theme.onclick = () => {
  const to = dark() ? "light" : "dark";
  // The system's own choice is no choice of the reader.
  if (to === (night.matches ? "dark" : "light")) delete page.dataset.theme;
  else page.dataset.theme = to;
  try {
    if (page.dataset.theme) localStorage.setItem("holdback-docs-theme", to);
    else localStorage.removeItem("holdback-docs-theme");
  } catch {}
  tell();
};
night.onchange = tell;
tell();

/* The same place in the other language. */
$("#language").addEventListener("click", (e) => {
  if (location.hash) e.currentTarget.hash = location.hash;
});

/* copy */
async function copy(text, button) {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    return;
  }
  button.classList.add("done");
  setTimeout(() => button.classList.remove("done"), 1400);
}
for (const box of document.querySelectorAll(".code")) {
  box.append($("#copy").content.cloneNode(true));
  $(".copy", box).onclick = (e) => copy($("pre", box).textContent, e.currentTarget);
}
$("#markdown")?.addEventListener("click", async (e) => {
  const button = e.currentTarget;
  const text = await (await fetch(button.dataset.from)).text();
  const label = button.textContent;
  await copy(text, button);
  button.textContent = page.lang === "en" ? "Copied" : "已复制";
  setTimeout(() => (button.textContent = label), 1400);
});

/* Enter works in the example too when nothing here has the keyboard. */
const live = $(".live iframe");
live && addEventListener("keydown", (e) => {
  const { top, bottom } = live.getBoundingClientRect();
  const box = live.contentDocument?.querySelector("#say");
  if (e.key !== "Enter" || document.activeElement !== document.body || top > innerHeight - 200 || bottom < 200 || !box) return;
  live.contentWindow.focus();
  box.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
});

/* the menu on a phone */
const rail = $("#rail");
const open = $("#open");
const menu = (on) => {
  rail.classList.toggle("open", on);
  open.setAttribute("aria-expanded", on);
};
open.onclick = () => menu(!rail.classList.contains("open"));
addEventListener("keydown", (e) => {
  if (e.key === "Escape" && rail.classList.contains("open")) {
    menu(false);
    open.focus();
  }
});
$(".rail [aria-current]")?.scrollIntoView({ block: "nearest" });

/* what is being read */
const contents = [...document.querySelectorAll(".toc a")];
if (contents.length) {
  const heads = contents.map((a) => document.getElementById(a.hash.slice(1)));
  let now = null;
  const look = () => {
    const end = innerHeight + scrollY > document.body.scrollHeight - 4;
    const at = end ? heads.length - 1 : heads.findLastIndex((h) => h.getBoundingClientRect().top < 120);
    if (contents[at] === now) return;
    now?.removeAttribute("aria-current");
    now = contents[at] ?? null;
    now?.setAttribute("aria-current", "true");
  };
  addEventListener("scroll", look, { passive: true });
  look();
}

/* search */
const find = $("#find");
const input = $("input", find);
const found = $("#found");
let entries = null;
const words = (text) => text.toLowerCase().match(/[\p{Script=Han}]+|[^\s\p{Script=Han}]+/gu) ?? [];

/** The parts of the pages that hold every word, those with a word in their title first. */
function search(query) {
  const asked = words(query);
  if (!asked.length) return [];
  return entries
    .map((entry, i) => {
      const [, title, label, text] = entry;
      const [t, l, x] = [title, label, text].map((s) => s.toLowerCase());
      let score = 0;
      for (const w of asked) {
        const here = (l.startsWith(w) ? 12 : l.includes(w) ? 8 : 0) + (t.includes(w) ? 4 : 0) + (x.includes(w) ? 1 : 0);
        if (!here) return null;
        score += here;
      }
      return { entry, score: score - i / 1000 };
    })
    .filter(Boolean)
    .sort((a, b) => b.score - a.score)
    .slice(0, 12)
    .map((r) => r.entry);
}

/** A piece of `text` around the first word, with the words marked. */
function piece(text, asked, whole = false) {
  const low = text.toLowerCase();
  const first = Math.min(...asked.map((w) => low.indexOf(w)).filter((i) => i >= 0), Infinity);
  let from = whole || first === Infinity ? 0 : Math.max(0, first - 50);
  if (from) from = text.indexOf(" ", from) >= 0 && text.indexOf(" ", from) < first ? text.indexOf(" ", from) + 1 : from;
  const shown = (from ? "… " : "") + text.slice(from, whole ? undefined : from + 200);
  const out = document.createDocumentFragment();
  const parts = shown.split(new RegExp(`(${asked.map((w) => w.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("|")})`, "gi"));
  parts.forEach((p, i) => out.append(i % 2 ? Object.assign(document.createElement("mark"), { textContent: p }) : p));
  return out;
}

function pick(to) {
  const all = [...found.children];
  const was = all.findIndex((a) => a.ariaSelected === "true");
  const next = all[(to + all.length) % all.length];
  if (all[was]) all[was].ariaSelected = "false";
  if (!next) return input.removeAttribute("aria-activedescendant");
  next.ariaSelected = "true";
  next.scrollIntoView({ block: "nearest" });
  input.setAttribute("aria-activedescendant", next.id);
}

function show() {
  const asked = words(input.value);
  const hits = search(input.value);
  found.replaceChildren(
    ...hits.map(([url, title, label, text], i) => {
      const a = Object.assign(document.createElement("a"), { href: root + url, id: `hit-${i}`, role: "option", ariaSelected: "false" });
      const b = document.createElement("b");
      b.append(piece(label, asked, true));
      a.append(b);
      if (title !== label) a.append(Object.assign(document.createElement("small"), { textContent: title }));
      const p = document.createElement("p");
      p.append(piece(text, asked));
      a.append(p);
      a.onpointermove = () => a.ariaSelected === "true" || pick(i);
      a.onclick = () => find.close();
      return a;
    }),
  );
  $("#none").hidden = !asked.length || hits.length > 0;
  pick(0);
  found.scrollTop = 0;
}

async function openSearch() {
  if (find.open) return;
  menu(false);
  find.showModal();
  input.focus();
  input.select();
  entries ??= await (await fetch(`${root}search.json`)).json();
  if (input.value) show();
}
for (const button of document.querySelectorAll("button.find")) {
  button.onclick = openSearch;
  button.onpointerenter = async () => (entries ??= await (await fetch(`${root}search.json`)).json());
}
addEventListener("keydown", (e) => {
  const typing = /^(INPUT|TEXTAREA)$/.test(document.activeElement?.tagName ?? "");
  if ((e.key === "k" && (e.metaKey || e.ctrlKey)) || (e.key === "/" && !typing)) {
    e.preventDefault();
    void openSearch();
  }
});
input.oninput = () => entries && show();
input.onkeydown = (e) => {
  const at = [...found.children].findIndex((a) => a.ariaSelected === "true");
  if (e.key === "ArrowDown" || e.key === "ArrowUp") {
    e.preventDefault();
    pick(at + (e.key === "ArrowDown" ? 1 : -1));
  }
  if (e.key === "Enter" && !e.isComposing) found.children[at]?.click();
  // Chrome would only empty the field.
  if (e.key === "Escape" && !e.isComposing) {
    e.preventDefault();
    find.close();
  }
};
find.onclick = (e) => {
  if (e.target === find || e.target.closest(".close")) find.close();
};
if (!/Mac|iP/.test(navigator.platform)) for (const key of document.querySelectorAll(".field kbd")) key.textContent = "Ctrl K";
