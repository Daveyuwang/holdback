// Makes the pictures of the workbench in docs/, in both languages: `oversight-demo.gif`, in which the user sends what is
// open and the agent of `holdback demo` closes it, `oversight-board.png`, and `oversight-asks.png` with an agent that
// waits for the user. Needs the release build, Chrome, and ffmpeg on PATH or in FFMPEG.
//
//     node record.mjs
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { browser, sleep } from "./tests/chrome.mjs";
import { visit, workbench } from "./tests/workbench.mjs";

const DOCS = resolve(import.meta.dirname, "../../docs");
/** How long the first and the last picture stay, and the longest time that nothing moves in between, in seconds. */
const [FIRST, LAST, STILL] = [2.6, 4, 0.9];

async function record(chrome, lang, end) {
  const dir = mkdtempSync(join(tmpdir(), "holdback-record-"));
  const bench = await workbench({ lang, pace: 900 });
  const file = `oversight-demo${end}.gif`;
  try {
    // As wide as the text of a page on GitHub, so that nothing is scaled.
    const look = (height, width = 820) => visit(chrome, bench, { width, height, scale: 2, lang: lang === "zh" ? "zh-CN" : "en-US" });
    const board = await look(850);
    await board.go("queue");
    await sleep(1500);
    await board.shot(join(DOCS, `oversight-board${end}.png`));
    const asks = await look(540, 960);
    await asks.enter("acme-store");
    await asks.until("document.querySelectorAll('.others .n').length === 2", "the other projects");
    await sleep(1500);
    await asks.shot(join(DOCS, `oversight-asks${end}.png`));
    const p = await look(640);
    await p.go("discount");
    await sleep(1500);
    const frames = [];
    let last = "";
    const take = async () => {
      const path = join(dir, `${frames.length}.png`);
      await p.shot(path);
      const now = createHash("sha256").update(readFileSync(path)).digest("hex");
      if (now !== last) frames.push([path, Date.now()]);
      last = now;
    };
    await take();
    await p.focus();
    await p.press("Enter");
    const done = async () => !(await p.has(".hole, .tag")) && (await p.ghost()) !== "";
    for (let settled = 0; settled < 8; settled = (await done()) ? settled + 1 : 0) await take();
    const list = frames.map(([path, at], i) => {
      const lasts = i === 0 ? FIRST : i === frames.length - 1 ? LAST : Math.min(STILL, (frames[i + 1][1] - at) / 1000);
      return `file '${path}'\nduration ${lasts.toFixed(3)}\n`;
    });
    // The last picture is named twice: ffmpeg does not keep the duration of the final entry.
    writeFileSync(join(dir, "list"), `${list.join("")}file '${frames.at(-1)[0]}'\n`);
    const draw = "split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=none:diff_mode=rectangle";
    execFileSync(process.env.FFMPEG ?? "ffmpeg", ["-y", "-loglevel", "error", "-f", "concat", "-safe", "0", "-i", join(dir, "list"), "-fps_mode", "vfr", "-vf", draw, join(DOCS, file)], { stdio: "inherit" });
    console.log(`${file}: ${frames.length} pictures, ${Math.round(readFileSync(join(DOCS, file)).length / 1024)} KB`);
  } finally {
    await bench.stop();
    rmSync(dir, { recursive: true, force: true });
  }
}

const chrome = await browser();
try {
  await record(chrome, "en", "");
  await record(chrome, "zh", ".zh-CN");
} finally {
  await chrome.close();
}
