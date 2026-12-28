# Minimal-app performance line

This is the **small-app baseline**, not a claim about Markdown chat, Code-OSS, mobile, or the ISO. Use the existing [Hello TSX fixture](../../examples/hello-tsx/app.tsx). Keep the same source, host, renderer, scale, and feature set across comparisons. Do not treat **2.4 MB standalone binary, 15 MB idle RSS, or 100 ms launch-to-first-frame** as measured values or as CI thresholds.

## Standalone build and receipt

Use a real graphical session on the target Mac. Linux can use a local desktop or Xvfb (different environment; compare it separately). Build from a clean source revision with the repo-pinned Rust toolchain. Keep `CARGO_TARGET_DIR` default for the paths below. The window path intentionally uses the CPU renderer and PNG support; this does not reproduce a historical Skia artifact.

```bash
mkdir -p target/minimal-app
set -o pipefail
{
  git rev-parse HEAD
  git status --porcelain
  rustc -vV
  cargo build --release -p w3cos-cli &&
  W3COS_RUNTIME_FEATURES=cpu-render,image-png target/release/w3cos build \
    examples/hello-tsx/app.tsx --release --output target/minimal-app/hello
} 2>&1 | tee target/minimal-app/build.log

python3 tools/perf-minimal-app/run.py target/minimal-app/hello \
  --source examples/hello-tsx/app.tsx --build-receipt target/minimal-app/build.log \
  --out target/minimal-app/receipt
```

Add `--package /path/to/actual-distribution-archive` only if that artifact was produced. The package is a distinct number, not added again to the file total.

## Optional shared-runtime deployment (Linux)

Build the same Hello source as a component bundle through `w3cos build … --shared --release --output …/hello.w3app`. Build the [shared runtime](../SHARED_RUNTIME.md) with explicit capture support in the measured binary:

```bash
CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \\
  CARGO_PROFILE_RELEASE_PANIC=unwind cargo rustc -p w3cos-runtime --release --lib \\
  --no-default-features --features cpu-render,dynamic-js,desktop,image-png --crate-type cdylib
cargo build --release -p w3cos-runtime-host
```

Pass the bundle as the application, `--launcher target/release/w3cos-runtime-host --shared-runtime target/release/libw3cos_runtime.so`, and provide its own build log. Keep image support in the timed binary, but disable capture in the timed launch. This configuration stays a separate deployment profile; do not call the bundle alone a standalone executable. The report records bundle, launcher and runtime separately, plus the sum of those known files; the sum omits OS libraries and assets not listed. Record the archive separately as the physical distribution size.

## What the receipt means

- Each timed sample launches a fresh process; OS page caches are not flushed. The receipt includes spawn-return and launch-to-first-present-marker as distinct wall-clock intervals. Neither is a measurement of monitor scanout or input readiness: the runtime emits the marker after returning from its first native presenter call. Display acknowledgment and interaction readiness stay null.
- Before sampling, a **separate untimed launch** audits the first CPU raster. It saves the PNG and verifies the fixture's three expected opaque colors (root background and button palette). This rejects blank and wrong-scene frames, but does not establish per-frame pixel equivalence, font correctness, or interaction readiness. Capturing/decoding/hashing the audit image is outside all timed launches.
- RSS is for the app/host process, not the unrelated desktop or Xvfb session. The reported peak is the largest observed sample, not the kernel lifetime high-water mark. Idle RSS is the median over the 250–750 ms window after the first-present marker. Actual sampling may be slower than the requested 20 ms, especially with macOS `ps`. Early exit, missing frame marker, missing expected colors, or insufficient idle samples fails the receipt.
- Inspect raw samples and keep the exact executable and receipt together. Run each candidate against its baseline in alternate order on the same machine. CI's generic Rust jobs cover repository integration, not this desktop receipt. It can be run directly on the graphical test machine. Do not compare its startup/RSS to headless CPU raster or to a full desktop application's process tree.

The harness requires Python 3.11 or later. Its image-proof unit tests do not require a display:

```sh
python3 -m unittest discover -s tests/scripts -p test_minimal_app_perf.py -v
```
