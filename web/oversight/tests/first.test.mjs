// The first minutes: a computer that has never seen holdback, from the installer to the first picture. Looking around
// must change nothing that belongs to the user's agents.
import { deepEqual, equal, match, ok } from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { it } from "node:test";
import { browser } from "./chrome.mjs";
import { BINARY, visit } from "./workbench.mjs";

const ROOT = resolve(import.meta.dirname, "../../..");
/** Settings that the clients of this computer already have. */
const THEIRS = {
  ".claude/settings.json": '{"model": "opus", "env": {"EDITOR": "vim"}}\n',
  ".codex/config.toml": 'model = "made-up"\n',
  ".config/opencode/opencode.json": '{"theme": "system"}\n',
};
const target = { darwin: { arm64: "aarch64-apple-darwin", x64: "x86_64-apple-darwin" }, linux: { arm64: "aarch64-unknown-linux-musl", x64: "x86_64-unknown-linux-musl" } }[process.platform][process.arch];

it("from the installer to the first picture, without touching the user's agents", { timeout: 120_000 }, async (t) => {
  const base = mkdtempSync(join(tmpdir(), "holdback-first-"));
  const home = join(base, "home");
  const project = join(home, "work/fresh");
  mkdirSync(project, { recursive: true });
  for (const [file, text] of Object.entries(THEIRS)) {
    mkdirSync(dirname(join(home, file)), { recursive: true });
    writeFileSync(join(home, file), text);
  }
  const files = () => readdirSync(home, { recursive: true }).filter((f) => statSync(join(home, f)).isFile()).sort();
  const before = files();
  const env = { HOME: home, TMPDIR: base, PATH: `${join(home, ".local/bin")}:/usr/bin:/bin:/usr/sbin:/sbin`, HOLDBACK_NO_BROWSER: "1", HOLDBACK_NO_SERVICE_CTL: "1", HOLDBACK_PORT: "9" };
  const run = (command, ...args) => execFileSync(command, args, { cwd: project, env, encoding: "utf8" });
  const chrome = await browser();
  let child;
  try {
    const archive = join(base, `holdback-${target}.tar.gz`);
    run("tar", "-czf", archive, "-C", dirname(BINARY), "holdback");
    writeFileSync(`${archive}.sha256`, `${createHash("sha256").update(readFileSync(archive)).digest("hex")}  holdback\n`);
    env.HOLDBACK_ARCHIVE = archive;
    match(run("sh", join(ROOT, "install.sh")), /installed holdback [^\n]*\nnext: holdback +see what your agents left open/);
    run("git", "init", "-q");

    // The bare command, typed in a terminal.
    const started = Date.now();
    child = spawn("script", process.platform === "darwin" ? ["-q", "/dev/null", "holdback"] : ["-qfc", "holdback", "/dev/null"], { cwd: project, env, stdio: ["ignore", "pipe", "inherit"] });
    const url = await new Promise((done, fail) => {
      let said = "";
      child.stdout.on("data", (d) => {
        said += d;
        const link = said.match(/http:\S+token=\w+\S*/);
        if (link) done(link[0]);
      });
      child.once("exit", () => fail(new Error(`holdback stopped: ${said}`)));
    });
    const p = await visit(chrome, { url }, { width: 1280, height: 860 });
    await p.click("main .btn");
    await p.until("document.querySelector('.tape .hole')", "the first picture");
    t.diagnostic(`${Date.now() - started} ms from the command to the first picture`);
    ok((await p.box()).length > 0, "with something to say to the agent");
    deepEqual(p.errors, []);
    await p.close();
  } finally {
    child?.kill("SIGKILL");
    await chrome.close();
  }
  const added = files().filter((f) => !before.includes(f) && !f.includes("/.git/"));
  deepEqual(added.filter((f) => f !== ".local/bin/holdback" && !f.startsWith(".local/state/holdback/")), [], "only its own files are new");
  for (const [file, text] of Object.entries(THEIRS)) equal(readFileSync(join(home, file), "utf8"), text, file);
  rmSync(base, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
});
