// Geometry oracle only. Run with Node 20+; uses only built-in modules.
import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const [binaryArg, chromeArg, fontArg, outputArg, ...extra] = process.argv.slice(2);
if (!binaryArg || !chromeArg || !fontArg || !outputArg || extra.length) {
  console.error("usage: node scripts/markdown-chat-chrome.mjs RUNTIME_BENCH CHROME FONT.ttf RECEIPT.json");
  process.exit(2);
}
const binary = resolve(binaryArg);
const chrome = resolve(chromeArg);
const temp = await mkdtemp(join(tmpdir(), "w3cos-markdown-oracle-"));
const digest = (bytes) => createHash("sha256").update(bytes).digest("hex");
const requireThat = (ok, message) => { if (!ok) throw new Error(message); };
const delays = (ms) => new Promise((done) => setTimeout(done, ms));
let child;

function native(args, font, mode) {
  const env = { ...process.env, W3COS_MARKDOWN_ORACLE_FONT: font };
  delete env.W3COS_LAYOUT_NG_VERIFY;
  delete env.W3COS_LAYOUT_NG_TRACE;
  if (mode === "off") env.W3COS_LAYOUT_NG = "0";
  else delete env.W3COS_LAYOUT_NG;
  const out = spawnSync(binary, args, { env, encoding: "utf8", timeout: 120000 });
  if (out.error) throw out.error;
  requireThat(out.status === 0, `native ${mode} failed: ${out.stderr}`);
  return out.stdout;
}

function connect() {
  child = spawn(chrome, [
    "--headless", "--no-first-run", "--no-default-browser-check",
    "--disable-background-networking", "--disable-sync", "--disable-extensions",
    "--remote-debugging-pipe", `--user-data-dir=${join(temp, "profile")}`,
    // W3COS scroll containers do not reserve classic scrollbar gutters.
    // Hide Chrome's scrollbars so the used content width matches that model
    // (and the headless Chrome measurements elsewhere in this repository).
    "--hide-scrollbars",
    "about:blank",
  ], { stdio: ["ignore", "ignore", "pipe", "pipe", "pipe"] });
  const pending = new Map();
  let next = 0, buffer = "", failure = null, stderr = "";
  child.stderr.setEncoding("utf8").on("data", (text) => { stderr = (stderr + text).slice(-4000); });
  const abort = (error) => {
    failure ??= error;
    for (const fn of pending.values()) fn(error);
  };
  child.on("error", abort);
  child.on("exit", (status) => abort(new Error(`Chrome exited (${status}): ${stderr}`)));
  child.stdio[3].on("error", abort);
  child.stdio[4].setEncoding("utf8").on("data", (text) => {
    buffer += text;
    for (let pos; (pos = buffer.indexOf("\0")) !== -1;) {
      const line = buffer.slice(0, pos);
      buffer = buffer.slice(pos + 1);
      if (!line) continue;
      let msg;
      try { msg = JSON.parse(line); } catch (error) { abort(error); return; }
      pending.get(msg.id)?.(msg.error ? new Error(msg.error.message) : null, msg.result);
    }
  });
  return (method, params = {}, sessionId) => new Promise((done, reject) => {
    if (failure) { reject(failure); return; }
    const id = ++next;
    const timer = setTimeout(() => pending.get(id)?.(new Error(`CDP timeout: ${method}`)), 20000);
    pending.set(id, (error, result) => {
      clearTimeout(timer);
      pending.delete(id);
      if (error) reject(error);
      else done(result);
    });
    child.stdio[3].write(JSON.stringify({ id, method, params, sessionId }) + "\0");
  });
}

async function browser(fixture, bytes) {
  const send = connect();
  const version = await send("Browser.getVersion");
  const { targetId } = await send("Target.createTarget", { url: "about:blank" });
  const { sessionId } = await send("Target.attachToTarget", { targetId, flatten: true });
  const cdp = (method, params) => send(method, params, sessionId);
  const evalJS = async (expression) => {
    const result = await cdp("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    requireThat(!result.exceptionDetails, result.exceptionDetails?.exception?.description ?? "Chrome JS failed");
    return result.result.value;
  };
  await cdp("Emulation.setDeviceMetricsOverride", { width: 800, height: 600, deviceScaleFactor: 1, mobile: false });
  const nav = await cdp("Page.navigate", { url: pathToFileURL(fixture).href });
  requireThat(!nav.errorText, `Chrome navigation failed: ${nav.errorText}`);
  for (let n = 0; n < 50 && !(await evalJS("!!window.markdownBench")); n++) await delays(100);
  const result = await evalJS(`(async () => {
    const face = await new FontFace("MarkdownBenchMono", "url(data:font/ttf;base64,${bytes.toString("base64")})").load();
    document.fonts.add(face);
    await document.fonts.ready;
    const b = window.markdownBench, chat = document.getElementById("chat");
    b.prepare("geometry");
    const rows = [];
    for (let i = 0; i <= b.updates; i++) {
      if (i) b.append(i);
      rows.push({ y: b.geometry(), scroll: chat.scrollTop });
    }
    return { rows, viewport: [innerWidth, innerHeight, devicePixelRatio], history: chat.children.length - 2 };
  })()`);
  await cdp("DOM.enable");
  await cdp("CSS.enable");
  const { root } = await cdp("DOM.getDocument");
  const { nodeId } = await cdp("DOM.querySelector", { nodeId: root.nodeId, selector: "#reply" });
  const { fonts } = await cdp("CSS.getPlatformFontsForNode", { nodeId });
  requireThat(fonts.length > 0 && fonts.every((f) => f.isCustomFont && f.glyphCount > 0), "Chrome fell back from the oracle font");
  requireThat(JSON.stringify(result.viewport) === "[800,600,1]" && result.history === 200 && result.rows.length === 26, "wrong Chrome fixture scope");
  return { ...result, fonts, version: version.product };
}

function compare(report, oracle, mode) {
  requireThat(report.phase === "geometry" && report.history === 200 && report.updates === 25 &&
    report.requested_layout_mode === mode && JSON.stringify(report.viewport) === "[800,600]", `wrong native scope (${mode})`);
  const ys = report.geometry_y, scrolls = report.geometry_scroll;
  requireThat([ys, scrolls].every((values) => Array.isArray(values) && values.length === 26 &&
    values.every(Number.isFinite)), `missing native geometry (${mode})`);
  return oracle.rows.map(({ y, scroll }, step) => ({
    step, chromeY: y, nativeY: ys[step], chromeScroll: scroll, nativeScroll: scrolls[step],
    screenDeltaError: (ys[step] - ys[0]) - (y - oracle.rows[0].y),
    viewportYError: ys[step] - y,
    scrollError: scrolls[step] - scroll,
  }));
}

try {
  const bytes = await readFile(fontArg);
  requireThat(bytes.length > 0 && bytes.length < 2_000_000, "supply a small TTF covering the fixture");
  const font = join(temp, "oracle.ttf"), fixture = join(temp, "chat.html");
  await writeFile(font, bytes);
  const html = native(["--markdown-fixture"], font, "on");
  requireThat(html.includes("MarkdownBenchMono"), "benchmark binary lacks oracle-font support");
  await writeFile(fixture, html);
  const oracle = await browser(fixture, bytes);
  const lanes = {};
  for (const mode of ["on", "off"]) {
    const report = JSON.parse(native(["--markdown-phase", "geometry"], font, mode));
    const rows = compare(report, oracle, mode);
    const tolerancePx = 0.05;
    lanes[mode] = {
      rows, tolerancePx,
      geometryMatches: rows.every((r) => [r.screenDeltaError, r.viewportYError, r.scrollError]
        .every((x) => Math.abs(x) <= tolerancePx)),
    };
  }
  const result = {
    fixture: "markdown-chat-v1", history: 200, updates: 25,
    scope: "public follower geometry and scroll position only; no rendering, route or timing verdict",
    fontSha256: digest(bytes), fixtureSha256: digest(html),
    nativeBinarySha256: digest(await readFile(binary)), oracle, lanes,
  };
  await writeFile(outputArg, JSON.stringify(result, null, 2) + "\n", { flag: "wx" });
  console.log(JSON.stringify(Object.fromEntries(Object.entries(lanes).map(([mode, r]) => [mode, r.geometryMatches]))));
  if (!lanes.on.geometryMatches) process.exitCode = 1;
} finally {
  if (child?.pid && child.exitCode === null && child.signalCode === null) {
    const exit = new Promise((done) => child.once("exit", done));
    child.kill("SIGKILL");
    await exit;
  }
  await rm(temp, { recursive: true, force: true }).catch(() => {});
}
