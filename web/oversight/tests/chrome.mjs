// Drives the Chrome that is installed here, headless and with a profile of its own, so that the tests download nothing.
import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join } from "node:path";

export const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
/** SLOW=6 makes the page as slow as on a busy computer, where a test that does not wait for something fails. */
const SLOW = Number(process.env.SLOW ?? 1);

function find() {
  const names = ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser", "chrome"];
  const paths = process.env.PATH.split(delimiter).flatMap((dir) => names.map((name) => join(dir, name)));
  const found = [process.env.CHROME, "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", ...paths].find((p) => p && existsSync(p));
  if (!found) throw new Error("no Chrome here; set CHROME to its path");
  return found;
}

export async function browser() {
  process.setMaxListeners(0);
  const profile = mkdtempSync(join(tmpdir(), "holdback-chrome-"));
  const flags = ["--headless=new", "--remote-debugging-port=0", `--user-data-dir=${profile}`, "--no-first-run", "--no-default-browser-check", "--disable-extensions", "--disable-background-timer-throttling", "--disable-renderer-backgrounding", "--disable-backgrounding-occluded-windows", "--hide-scrollbars"];
  // Chrome's sandbox needs rights that the containers of a CI service often lack. The page is our own.
  if (process.env.CI) flags.push("--no-sandbox");
  const chrome = spawn(find(), [...flags, "about:blank"], { stdio: "ignore" });
  process.once("exit", () => {
    chrome.kill("SIGKILL");
    rmSync(profile, { recursive: true, force: true });
  });
  // A signal ends a process without "exit", and Chrome would go on alone.
  for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) process.once(signal, () => process.exit(1));
  const note = join(profile, "DevToolsActivePort");
  // The first start on a fresh computer can take half a minute.
  let port;
  for (let i = 0; i < 1200 && !port && chrome.exitCode === null; i++) {
    await sleep(50);
    port = existsSync(note) && readFileSync(note, "utf8").split("\n")[0];
  }
  if (!port) throw new Error(`Chrome did not start (exit code ${chrome.exitCode})`);

  /** Opens `url`. `before` runs in the page ahead of its own code. */
  async function page(url, { width = 1280, height = 860, scale = 1, dark = false, lang = "zh-CN", before = "" } = {}) {
    const tab = await (await fetch(`http://127.0.0.1:${port}/json/new?about:blank`, { method: "PUT" })).json();
    const socket = new WebSocket(tab.webSocketDebuggerUrl);
    await new Promise((ready) => (socket.onopen = ready));
    const waiting = new Map();
    const errors = [];
    let id = 0;
    socket.onmessage = ({ data }) => {
      const m = JSON.parse(data);
      if (m.id) {
        waiting.get(m.id)(m);
        waiting.delete(m.id);
      } else if (m.method === "Fetch.requestPaused") {
        const { requestId, responseStatusCode: responseCode, responseHeaders } = m.params;
        void cdp("Fetch.fulfillRequest", { requestId, responseCode, responseHeaders: responseHeaders.filter((h) => !/^content-(length|encoding)$/i.test(h.name)), body: readFileSync(process.env.PAGE).toString("base64") });
      } else if (m.method === "Runtime.exceptionThrown") errors.push(m.params.exceptionDetails.exception?.description ?? m.params.exceptionDetails.text);
      else if (m.method === "Runtime.consoleAPICalled" && m.params.type === "error") errors.push(m.params.args.map((a) => a.value ?? a.description).join(" "));
    };
    // A page that is closed answers nothing any more, and nobody waits for it.
    socket.onclose = () => waiting.forEach((done) => done({ result: {} }));
    const cdp = (method, params = {}) =>
      new Promise((done, fail) => {
        const late = setTimeout(() => fail(new Error(`no answer to ${method}`)), 20_000);
        waiting.set(++id, (answer) => {
          clearTimeout(late);
          done(answer);
        });
        socket.send(JSON.stringify({ id, method, params }));
      });
    const js = async (expression) => {
      const { result } = await cdp("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true, userGesture: true });
      if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description ?? result.exceptionDetails.text);
      return result.result.value;
    };
    const size = (w, h) => cdp("Emulation.setDeviceMetricsOverride", { width: w, height: h, deviceScaleFactor: scale, mobile: w < 768 });
    const media = (features) => cdp("Emulation.setEmulatedMedia", { features: Object.entries(features).map(([name, value]) => ({ name, value })) });
    await cdp("Runtime.enable");
    await cdp("Page.enable");
    await cdp("Emulation.setFocusEmulationEnabled", { enabled: true });
    await size(width, height);
    await media({ "prefers-color-scheme": dark ? "dark" : "light" });
    // What the page copies is kept, and the clipboard of the computer stays as it is.
    const copy = `window.COPIED = null; Object.defineProperty(navigator, "clipboard", { value: { writeText: async (t) => { window.COPIED = t; } } }); Object.defineProperty(navigator, "language", { value: ${JSON.stringify(lang)} });`;
    await cdp("Page.addScriptToEvaluateOnNewDocument", { source: copy + before });
    if (SLOW > 1) await cdp("Emulation.setCPUThrottlingRate", { rate: SLOW });
    // With PAGE=dist/index.html the tests look at that file in place of the page inside the binary.
    if (process.env.PAGE) await cdp("Fetch.enable", { patterns: [{ urlPattern: "http://127.0.0.1:*/", requestStage: "Response" }] });
    await cdp("Page.navigate", { url });

    const CODES = { Tab: 9, Enter: 13, Escape: 27, " ": 32, ArrowRight: 39 };
    return {
      js,
      cdp,
      size,
      media,
      errors,
      close: () => cdp("Page.close"),
      /** Presses a key, as the keyboard does. */
      async press(key) {
        const text = key === "Enter" ? "\r" : key.length === 1 ? key : undefined;
        for (const type of ["keyDown", "keyUp"]) await cdp("Input.dispatchKeyEvent", { type, key, code: key, text: type === "keyDown" ? text : undefined, windowsVirtualKeyCode: CODES[key] });
      },
      async shot(file) {
        const { result } = await cdp("Page.captureScreenshot", { format: file.endsWith(".png") ? "png" : "jpeg", ...(file.endsWith(".png") ? {} : { quality: 88 }) });
        writeFileSync(file, Buffer.from(result.data, "base64"));
      },
      /** Waits until `expression` is true in the page. A page that is being loaded has nothing to read yet. */
      async until(expression, what = expression, ms = 15_000) {
        let why;
        for (const end = Date.now() + ms * SLOW; Date.now() < end; await sleep(25)) if (await js(`!!(${expression})`).catch((e) => void (why = e))) return;
        throw new Error(`never came: ${what}`, { cause: why });
      },
    };
  }

  const close = async () => {
    const gone = new Promise((done) => chrome.once("exit", done));
    chrome.kill();
    await gone;
    rmSync(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
  };
  return { page, close };
}
