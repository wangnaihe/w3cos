# Markdown chat benchmark

This is a synthetic, deterministic Markdown-shaped DOM (code blocks, links and list items), not a benchmark of Markdown parsing. Full runs contain 200 historical messages and 25 operations. The default runtime benchmark also runs a 16-history / 3-operation smoke on the same code in CI, with no cross-machine speed threshold.

```sh
cargo build --profile runtime-bench -p w3cos-runtime --bin w3cos-runtime-bench --no-default-features --features cpu-render
bench=target/runtime-bench/w3cos-runtime-bench
"$bench" --markdown-phase geometry --output geometry.json
"$bench" --markdown-phase paint --output paint.json
"$bench" --markdown-phase scroll --output scroll.json
"$bench" --markdown-fixture --output chat.html
```

- **Geometry:** append text and synchronously read the following block via the public DOM geometry method. No raster work. The block must move.
- **Paint:** append the same text and produce a CPU RGBA frame without first querying geometry after the edit. This is **append-to-raster**, not isolated paint time, GPU time, or presentation latency.
- **Scroll:** change only scrollTop (32 ↔ 0) and produce the CPU frame. Assert the read-back offset and a pixel change on every step.

Fixture construction, payload construction, the initial layout/frame and after-sample scans do not enter the per-operation timer. The raw per-operation samples preserve streaming order. The reported mode is the **requested** engine mode; it is not proof of NG selection. Geometry flush kinds show what work the caller did, not which engine supplied it. Do not use this benchmark as a Legacy retirement gate.

The exported HTML uses the same DOM, format, viewport target and payload. In an isolated Chrome profile, load it at 800×600, DPR 1, and use `window.markdownBench`. Call `prepare(phase)` and complete the warm frame before timing. Then call `append(1)` through `append(25)`; in the geometry lane follow each append with `geometry()`. For scrolling use `scroll(1)` through `scroll(25)`, with no append. Browser compositor/presentation should be captured from a separate trace; a screenshot or animation callback is not a direct CPU-raster timer. Match the actual resolved font before comparing timings across engines.

For W3COS A/B, compare the same phase on one machine with equivalent release settings, alternating order and saving raw receipts. On macOS, `/usr/bin/time -l` on the executable measures retired instructions for the full process, including setup and checks. This is not per-step instruction attribution; use each phase's raw wall time for the narrower timing boundary, and record compiler, machine, and binary checksums alongside the samples.

## Full geometry oracle

By default, the native CI benchmark additionally collects all 26 geometry
checkpoints (initial + 25 appends on 200 history items) in a fresh process.
The unpinned CI receipt is native diagnostic evidence only. Full paint and
scroll remain opt-in, and their timings are not compared to the geometry lane.

On a host with Node 20+, an ordinary sandbox-enabled Chrome install, and a
known TTF (for example WPT's Ahem.ttf), run:

```sh
node scripts/markdown-chat-chrome.mjs "$bench" "$CHROME" "$FONT" geometry-oracle.json
```

Pass an absolute Chrome executable path (on macOS the executable is inside
the Chrome app bundle). The script creates a fresh temporary profile and uses
the exported fixture plus the same copied TTF for both engines. It verifies
Chrome's custom-font use on the reply. W3COS registers the TTF as
`MarkdownBenchMono`. Reported font, fixture and binary SHA-256s identify inputs.
Run this as an ordinary user; do not turn off the Chrome sandbox to make the
command work.

Chrome is launched with `--hide-scrollbars`. On this fixture, headless Linux
Chrome otherwise reports `#chat` `clientWidth` 705 because it reserves a 15px
classic scrollbar. W3COS `overflow: auto` keeps `clientWidth` 720: scrollbars
take no layout space, matching the overlay model documented by LayoutNG.
Hiding Chrome's scrollbars makes the compared content width 720. It does not
decide the wrap result: with the flag set, default LayoutNG still differed from
Chrome by 20px on six steps until layout height used CSS word breaks.

The JSON includes public follower Y and scrollTop at every step in Chromium,
default W3COS and forced Legacy, with separate absolute viewport, scroll and
relative movement errors. Follower Y is `getBoundingClientRect().y`, which is
viewport-relative after the chat scroller is moved to the end. A default-mode
mismatch exits 1 **after** writing the receipt; a Legacy mismatch is a
diagnostic control. All comparisons allow at most 0.05 CSS px. This is an
isolated synthetic geometry oracle, not a screenshot comparator, speed test,
NG-selected-route proof, or full chat app benchmark.
