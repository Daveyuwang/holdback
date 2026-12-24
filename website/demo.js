// Stands in front of the workbench page and plays what demo.mjs recorded, in place of the program that the page asks.
// Nothing leaves the browser.
(() => {
  /** How long the pretend agent takes for a step, in ms. */
  const BEAT = 750;
  const around = parent === window ? null : parent.document;
  const link = new URLSearchParams(location.hash.slice(1));
  const lang = link.get("lang") ?? (navigator.language.startsWith("zh") ? "zh" : "en");
  link.delete("lang");
  link.set("example", "1");
  history.replaceState(null, "", `#${link}`);
  // A visitor is not asked whether this page may call them.
  delete window.Notification;
  const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
  const capital = (text) => text.charAt(0).toUpperCase() + text.slice(1);

  /* The page has the language and the theme of the documentation around it, and leaves nothing in the browser. */
  const memory = new Map([["holdback-lang", lang]]);
  Object.defineProperty(window, "localStorage", { value: { getItem: (k) => memory.get(k) ?? null, setItem: (k, v) => memory.set(k, v) } });
  const media = matchMedia.bind(window);
  const dark = media("(prefers-color-scheme: dark)");
  const night = Object.defineProperty(new EventTarget(), "matches", { get: () => (around?.documentElement.dataset.theme ? around.documentElement.dataset.theme === "dark" : dark.matches) });
  window.matchMedia = (query) => (query === dark.media ? night : media(query));
  const turned = () => night.dispatchEvent(new Event("change"));
  dark.addEventListener("change", turned);
  around?.addEventListener("theme", turned);

  /* It takes the keyboard only from a visitor who has pressed something in it. */
  let used = !around;
  for (const kind of ["pointerdown", "keydown"]) addEventListener(kind, () => (used = true), true);
  const { focus } = HTMLElement.prototype;
  HTMLElement.prototype.focus = function (how) {
    if (used) focus.call(this, { preventScroll: true, ...how });
  };

  /* Its clock stands where the recording began. */
  let late = 0;
  const Real = Date;
  window.Date = class extends Real {
    constructor(...at) {
      super(...(at.length ? at : [Real.now() - late]));
    }
    static now = () => Real.now() - late;
  };

  const get = fetch.bind(window);
  const files = {};
  const load = (path) => (files[path] ??= get(`.${path}.json`).then((answer) => answer.json()));
  const list = async (lang) => {
    const file = await load(`/${lang}/list`);
    late ||= Real.now() - file.now;
    return file;
  };

  /** A session that was opened: where it stands in the recording, and what the visitor did to it. */
  const opened = {};
  const open = async (path) => {
    const file = await load(path);
    return (opened[path] ??= { file, node: file.start, step: null, queue: [], off: new Set(), words: new Map(), said: null, mark: 1 });
  };
  let changes = 1;
  let ears = [];
  const changed = (s) => {
    changes++;
    if (s) s.mark++;
    ears.forEach((hear) => hear());
    ears = [];
  };

  /** An answer of the recording with what the visitor did since. */
  function dress(s, answer) {
    if (!answer.open) return answer;
    const asked = new Set(s.queue.flatMap((m) => m.items));
    const items = answer.open.map((i) => ({ ...i, off: s.off.has(i.id), busy: i.busy || asked.has(i.key) }));
    const left = items.filter((i) => !i.off && !i.busy);
    const later = s.queue.filter((m) => !m.taken);
    return {
      ...answer,
      open: items,
      request: s.off.size || asked.size ? { en: capital(left.map((i) => i.say.en).filter(Boolean).join(", ")), zh: left.map((i) => i.say.zh).filter(Boolean).join("，") } : answer.request,
      waiting: [...answer.waiting, ...later.map((m) => m.id)],
      turns: [...(answer.turns ?? []).map(([x, text, ...more]) => [x, s.words.get(text) ?? text, ...more]), ...later.map((m) => [1, m.text, true, true])],
      ...(s.said && { said: s.said, claim: null }),
    };
  }
  const recorded = (s) => s.file.answers[s.step ? s.step[0] : s.node.one];
  const row = (s) => {
    const r = s.file.answers[s.step ? s.step[1] : s.node.row];
    return { ...r, open: r.open - recorded(s).open.filter((i) => s.off.has(i.id)).length };
  };

  /** What the recording has for a message: one part, or one for each thing that it names. */
  function parts(s, { text, items }) {
    const { next } = recorded(s);
    const more = next.length && text.toLowerCase().includes(next[0].toLowerCase()) ? [`+${next[0]}`] : [];
    const whole = s.node.go[[...items].sort().concat(more).join("\n")];
    if (whole || items.length + more.length < 2) return [whole].filter(Boolean);
    const out = [];
    for (let node = s.node, names = [...items].sort(); names.length; names = names.slice(1)) {
      const part = node.go[names[0]];
      if (part) [node] = [part.to, out.push(part)];
    }
    return out;
  }

  /** The agent takes one message after the other. */
  async function work(s) {
    if (s.working) return;
    s.working = true;
    for (let m; (m = s.queue[0]); s.queue.shift(), changed(s)) {
      if (s.node.go.stop) await sleep(BEAT);
      const found = parts(s, m);
      m.taken = true;
      s.said = null;
      for (const [k, part] of found.entries()) {
        if (part.text) s.words.set(part.text, m.text);
        for (const step of k < found.length - 1 ? part.steps.slice(0, -1) : part.steps) {
          s.step = step;
          changed(s);
          await sleep(BEAT);
        }
        [s.node, s.step] = [part.to, null];
      }
      if (!found.length) {
        await sleep(BEAT);
        s.said = [[recorded(s).chinese ? "这是示例，我只做 holdback 指出的事。" : "This is a demo. I only do what holdback points out.", false]];
      }
    }
    s.working = false;
  }

  let messages = 0;
  const deeds = {
    example: async ({ lang }) => ({ repo: Object.values((await list(lang)).lists)[0].repo, session: `/${lang}/11110000` }),
    send: (q, s) => {
      const at = !s.queue.length && parts(s, q)[0]?.message;
      const id = at || `later-${++messages}`;
      s.queue.push({ id, text: q.text, items: q.items ?? [], taken: !!at });
      void work(s);
      return { id };
    },
    stop: (q, s) => {
      const part = s.node.go.stop;
      if (!part || s.queue.length) return { unsent: "away" };
      void (async () => {
        for (s.step of part.steps) {
          changed(s);
          await sleep(BEAT);
        }
        [s.node, s.step] = [part.to, null];
        changed(s);
      })();
      return { id: part.message };
    },
    answer: ({ test }, s) => {
      s.before = s.node;
      s.node = s.node.go[`answer ${test}`]?.to ?? s.node;
      return {};
    },
    unanswer: () => {
      for (const s of Object.values(opened)) if (s.before) [s.node, s.before] = [s.before, null];
      return {};
    },
    accept: ({ item }, s) => (s.off.add(item), {}),
    reopen: ({ item }, s) => (s.off.delete(item), {}),
    look: () => ({}),
    withdraw: () => ({ back: false }),
    let: ({ item, on }, s) => ((s.file.guard.values.find((v) => v.id === item).through = on), {}),
    switch: async ({ repo, client, on }) => {
      const { guard } = await list(repo.split("/")[1]);
      guard.clients.find((c) => c.id === client).on = on;
      return { note: null };
    },
    kind: async ({ repo, kind, on }) => (((await list(repo.split("/")[1])).guard.kinds[kind] = on), {}),
  };

  /** The sessions of all projects as they are now. */
  const projects = async (lang) => {
    const { lists, guard } = await list(lang);
    const guarded = guard.clients.some((c) => c.on);
    return Object.values(lists).map((all) => ({ ...all, guarded, sessions: all.sessions.map((r) => (opened[r.id] ? row(opened[r.id]) : r)) }));
  };

  const routes = {
    sessions: async (q) => [(await projects(q.get("repo").split("/")[1])).find((p) => p.repo === q.get("repo")), changes],
    projects: async (q) => {
      const others = (await projects(q.get("repo").split("/")[1])).filter((p) => p.repo !== q.get("repo"));
      const words = ({ repo, name, sessions }) => ({
        repo,
        name,
        open: sessions.reduce((n, s) => (s.running || s.asking ? n : n + s.open), 0),
        asks: sessions.filter((s) => s.asking).length,
        running: sessions.filter((s) => s.running).length,
      });
      return [{ projects: others.map(words), calls: [] }, changes];
    },
    session: async (q) => {
      const s = await open(q.get("session"));
      const view = ["view", "part"].filter((k) => q.has(k)).map((k) => `&${k}=${q.get(k)}`).join("");
      const far = !s.step || q.has("part") ? s.node.more[view] : undefined;
      return [dress(s, far === undefined ? recorded(s) : s.file.answers[far]), s.mark];
    },
    news: async (q, signal) => {
      const s = q.has("session") && (await open(q.get("session")));
      const marks = () => ({ list: `${changes}`, one: `${s ? s.mark : 0}`, around: `${changes}` });
      while (["list", "one", "around"].every((k) => !q.has(k) || q.get(k) === marks()[k])) {
        await new Promise((hear, stop) => {
          ears.push(hear);
          signal?.addEventListener("abort", () => stop(signal.reason), { once: true });
        });
      }
      return [marks()];
    },
    file: async (q) => {
      const { node, file } = await open(q.get("session"));
      return [file.answers[node.more[q.get("path")] ?? file.start.more[q.get("path")]]];
    },
    kept: async (q) => {
      const { guard } = await list((q.get("session") ?? q.get("repo")).split("/")[1]);
      return [{ ...guard, ...(q.get("session") && { values: (await open(q.get("session"))).file.guard.values }) }];
    },
    value: async (q) => [{ value: (await open(q.get("session"))).file.values[q.get("item")] }],
    version: async () => [{ version: (await projects("en"))[0].version }],
    do: async (q) => {
      const s = q.session && (await open(q.session));
      const said = await deeds[q.do](q, s);
      if (q.do !== "look" && q.do !== "example") changed(s);
      return [said];
    },
  };

  window.fetch = async (url, { body, signal } = {}) => {
    const at = new URL(url, "http://demo");
    const [answer, mark] = await routes[at.pathname.slice(5)](body ? JSON.parse(body) : at.searchParams, signal);
    return new Response(JSON.stringify(answer), { headers: { "x-holdback-mark": `${mark ?? ""}` } });
  };
})();
