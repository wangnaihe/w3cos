# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- **Desktop Media Session host adapter** — `navigator.mediaSession` publishes metadata and playback state to the host media center on desktop through the `host-media-session` feature (Linux MPRIS on the session bus with no extra crates, macOS `MPNowPlayingInfoCenter` / `MPRemoteCommandCenter`, Windows `SystemMediaTransportControls`) and delivers host media keys to page action handlers. The feature is on for the crate `default` set and `w3cos-shell`, and off for ordinary AOT linkage. A missing adapter keeps the existing warning and in-page state. A missing session bus or media center fails explicitly and does not report a successful publication. Headless CI keeps `install_applied` / `install_unavailable`. Unit tests do not open a desktop media session unless `W3COS_MEDIA_SESSION_DEVICE_TESTS=1`.
- **Desktop Storage Manager adapter** — `navigator.storage.estimate()` reports live `usage` / `quota` from the host volume (`statvfs` on Linux/macOS, `GetDiskFreeSpaceEx` on Windows) and measured bytes in the runtime storage roots (OPFS, IndexedDB, `localStorage`, persisted cookies). Unreadable storage or a failed volume query is `NotReadableError`; a missing adapter is `NotSupportedError`. `persist()` / `persisted()` return `true` only after an explicit `persistent-storage` grant and a durable host pin (OPFS copied out of the temp default); otherwise they return `false` and never invent a grant. `getDirectory()` is the existing File System Access OPFS root. No new crates: ordinary AOT linkage is unchanged.
- **Desktop Badging API host icon** — `navigator.setAppBadge` / `clearAppBadge` apply the badge to the host application icon on desktop through the `host-badging` feature (no extra crates: Linux Unity `LauncherEntry` on the session bus, macOS `NSDockTile`, Windows `ITaskbarList3` overlay). The feature is on for the crate `default` set and `w3cos-shell`, and off for ordinary AOT linkage. A missing adapter keeps the existing warning and process-local state. A failed host apply is `NotSupportedError` and does not report success. Headless CI keeps `install_applied` / `install_unavailable`. Unit tests do not touch the dock unless `W3COS_BADGING_DEVICE_TESTS=1`.
- **Desktop EyeDropper** — `EyeDropper.open()` picks a real screen pixel on desktop through the `host-eyedropper` feature (no extra crates: Linux `XGrabPointer` + 1×1 `XGetImage`, macOS CoreGraphics `CGWindowListCreateImage`, Windows `GetPixel`) and resolves `{ sRGBHex }` in spec `#rrggbb` form. The feature is on for the crate `default` set and `w3cos-shell`, and off for ordinary AOT linkage. User cancellation is `AbortError`; a missing adapter, display, grab, or screen-recording grant is `NotSupportedError` and does not invent a color. Headless CI keeps `set_eyedropper_color` / `set_eyedropper_aborted`. Unit tests do not grab the pointer unless `W3COS_EYEDROPPER_DEVICE_TESTS=1`.
- **Desktop Web Share adapter** — `navigator.share` requires transient user activation (`NotAllowedError` without it). With activation, desktop `host-web-share` presents the real OS share UI with the validated title, text, url, and files: Linux XDG Desktop Portal OpenURI/OpenFile chooser (`zbus`, no GTK), macOS `NSSharingServicePicker`, Windows `DataTransferManager`. The promise resolves only after the user completes the share; cancel is `AbortError`. A missing adapter, display, portal, or share target is `NotSupportedError` — never a fabricated success. The feature is on for the crate `default` set and `w3cos-shell`, and off for ordinary AOT linkage. Host injection (`install_completed` / `install_aborted` / `install_unavailable`) keeps unit and compiled-JS tests deterministic. Headless CI does not open a real sheet unless `W3COS_WEB_SHARE_DEVICE_TESTS=1`. Invalid payloads still reject `TypeError`.
- **Web Audio AudioParam automation and processing nodes** — AudioParam `setValueAtTime`, linear/exponential ramps, `setTargetAtTime`, `setValueCurveAtTime`, `cancelScheduledValues` and `cancelAndHoldAtTime` sample against the audio clock with spec exception behavior. Connecting a node into an AudioParam mixes with the intrinsic value. `BiquadFilterNode`, `IIRFilterNode`, `DelayNode` (including one-quantum delay in feedback cycles), `DynamicsCompressorNode`, `WaveShaperNode`, `ConvolverNode`, `ChannelSplitterNode`, `ChannelMergerNode` and `AnalyserNode` (`getFloatFrequencyData` / `getByteFrequencyData` / `getFloatTimeDomainData` / `getByteTimeDomainData`) render real samples. `PannerNode`, `ScriptProcessorNode`, `MediaElementAudioSourceNode` and `MediaStreamAudioDestinationNode` still output silence with a warning. AudioWorklet processor execution still rejects `NotSupportedError`.
- **Network Information live desktop adapter** — `navigator.connection` on desktop samples the real connection type and link `downlinkMax` from Linux `/sys/class/net` plus `/proc/net/route`, macOS `getifaddrs` / routing `sysctl`, and Windows `GetBestInterface` / `GetIfEntry`. `change` fires when the sampled state changes. Throughput, RTT, and `effectiveType` are not invented; a missing source keeps the static snapshot and warning. Host injection remains for tests. No new crates: ordinary AOT linkage is unchanged.
- **Compute Pressure live CPU telemetry** — `PressureObserver` on desktop samples real CPU pressure from Linux `/proc/stat` and `/proc/pressure/cpu` (PSI) when present, macOS `host_statistics`, and Windows `GetSystemTimes`, and maps readings to `nominal` / `fair` / `serious` / `critical`. Host injection remains for tests. A missing platform source keeps the existing warning and does not invent readings. No new crates: ordinary AOT linkage is unchanged.
- **Desktop Web MIDI hardware I/O** — `navigator.requestMIDIAccess` discovers real ALSA / CoreMIDI / WinMM ports through feature-gated `midir` (`web-midi`). `midi` is required for access; `midi-sysex` is required for `sysex: true` and for bytes `0xF0`..=`0xF7`. Denial is `NotAllowedError` / `SecurityError`. Input `midimessage`, `MIDIOutput.send`, `open`/`close`, and polled hot-plug `statechange` are live. Missing devices, including headless CI, return empty maps. Host injection remains for tests. Ordinary AOT linkage leaves the feature off.
- **Web Audio `decodeAudioData` and `setSinkId`** — `BaseAudioContext.decodeAudioData` decodes WAV/PCM, MP3, OGG/Vorbis and FLAC into a real `AudioBuffer` (Promise plus optional legacy callbacks). Corrupt or unsupported bytes reject `EncodingError` and never invent silence. `AudioContext.setSinkId` / `sinkId` / `sinkchange` and `AudioContextOptions.sinkId` select a cpal output device or `{ type: "none" }` silent output; unknown ids reject `NotFoundError`. AudioWorklet processor execution is still pending.
- **File System Access desktop pickers** — `showOpenFilePicker` (including `multiple`, `types` / `excludeAcceptAllOption`, and `startIn`), `showSaveFilePicker` (`suggestedName`, `types`), and `showDirectoryPicker` (`mode: "read" | "readwrite"`) open a real OS panel on desktop through the `host-file-picker` feature (`rfd`: XDG Desktop Portal / `ashpd` on Linux with no GTK, `NSOpenPanel`/`NSSavePanel` on macOS, `IFileDialog` on Windows). The feature is on for the crate `default` set and `w3cos-shell`, and off for ordinary AOT linkage. Headless CI keeps `set_native_directory` and the other host overrides. User cancellation is `AbortError`; a missing adapter, display, or portal is `NotSupportedError`. Returned handles read and write the chosen path, honoring read vs readwrite and `set_native_quota`.
- **SubtleCrypto remaining algorithms** — AES-CBC/CTR/KW, AES-192, AES-GCM variable IV and spec tag lengths, RSASSA-PKCS1-v1_5 / RSA-PSS / RSA-OAEP, ECDSA/ECDH P-256/P-384/P-521, and Ed25519/X25519, including `spki`/`pkcs8`/JWK where the Web Crypto spec requires them. SHA/HMAC/HKDF/PBKDF2 stay on `ring`. Unrecognized algorithms and unsupported combinations still reject `NotSupportedError`. `CryptoKey` structured cloning is still pending.
- **Shared DOM touch dispatch** — `w3cos-mobile::TouchEvent::dispatch()` hit-tests the live document (CSSOM boxes / `elementFromPoint` geometry) and delivers paired PointerEvent/TouchEvent lifecycles. A `Start` that misses every box is ignored; later phases stay on the active contact target. Android MotionEvent, iOS UITouch, click generation, and gesture arbitration are still not wired through this DTO.
- **SVG paint-only tile invalidation** — retained SVG rasters reuse 32px tiles when document topology and geometry stay the same and only paint (fill/stroke/opacity/visibility/text chunks) changes. Dirty bounding boxes are rerasterized with an 8px pad; topology or geometry changes still take a full tiled raster. SMIL/Web Animations still do not write computed values into this path, and there is no GPU vector tessellation.
- **Isolated dedicated Worker realms (dynamic-js)** — `new Worker(blob:)` / `new Worker(data:)` capture script bytes on the parent thread and execute them on the worker OS thread with a fresh W3VM (`self`, `postMessage`, `self.onmessage`). W3IR still rejects top-level undeclared `onmessage = …`. HTTP/file/dummy URLs still echo structured-clone messages. SharedWorker, AOT-compiled worker scripts, and MessagePort transfer into a worker are still unimplemented.
- **AOT Fetch in-flight abort** — without a page document URL, `fetch` with an AbortSignal runs native I/O on a worker and pumps timers/microtasks, so `Promise.then` / timer abort returns AbortError without waiting for the transport deadline. Background ureq I/O may still finish.

### Fixed
- **Main compiler CI** — `cargo test -p w3cos-compiler --lib --tests` now matches current ESM lowering (unbound names through the window intrinsic, `GetValue` via `get_property_checked`) and `for-in` skips non-enumerable `Object.prototype` methods. These suites were unreachable on `main` until #40 unblocked `cargo check`.
- **Runtime CI** — script-fetch cancel no longer races a 1 MiB kernel write burst; inline-block/flex shrink-wrap tests compare against the host font instead of assuming CJK em metrics.
- **ReadableStream BYOB filling** — `ReadableStreamBYOBReader.read(view)` now copies queued bytes into the supplied ArrayBufferView and returns a same-buffer prefix view. Byte-stream controllers expose a live `byobRequest`; `respond()` / `respondWithNewView()` complete in-flight BYOB reads. Leftover queued bytes stay available for the next read.
- **Compiled `for await...of`** — W3IR/AOT lowering of `for await...of` over async iterables and `ReadableStream` is covered by compiled-JS and AOT/W3VM differential tests.
- **Web Workers** (`w3cos_runtime::worker`) — W3C-standard background execution mapped onto native OS threads:
  - `Worker::spawn(opts, body)` runs a Rust closure on a dedicated thread; the closure receives a `WorkerScope` with browser-equivalent `recv` / `try_recv` / `post_message` / `report_error` methods.
  - `Worker::post_message` / `try_recv` / `poll_events` mirror the parent-side `MessageEvent` / `ErrorEvent` queue.
  - Cooperative `Worker::terminate()` drops the inbound channel and joins the thread; `WorkerScope::is_terminated` plus a polling `recv_timeout` ensures workers always exit cleanly.
  - `SharedWorker::spawn` keeps one thread alive across many `SharedWorkerPort`s (W3C `MessagePort` semantics) — `send_to(port_id, ...)`, `broadcast(...)`, per-port `poll_events`, and graceful disconnect when ports drop.
  - Examples: `cargo run -p w3cos-runtime --example worker_prime_sieve`, `cargo run -p w3cos-runtime --example pwa_install`.
- **PWA Web App Manifest support** (`w3cos_runtime::pwa`) — installs Progressive Web Apps as first-class W3C OS apps:
  - `PwaManifest::from_json` / `from_file` parse the W3C Web App Manifest (`name`, `short_name`, `id`, `start_url`, `scope`, `display`, `display_override`, `orientation`, `theme_color`, `background_color`, `icons`, `screenshots`, `shortcuts`, `categories`).
  - `PwaManifest::pick_icon(target_px)` selects the icon closest to a given square size (handles `sizes: any`, `purpose` filtering).
  - `PwaManifest::effective_display()` honours `display_override` per the spec.
  - `PwaManifest::into_app_manifest(fallback_id)` adapts a parsed manifest to a W3C OS `AppManifest` (frameless for `display: fullscreen`, derives a stable `id` from `start_url` when one isn't declared).
- **Web Standard APIs** — completes Phase 2.75 platform layer:
  - **WebSocket** (`w3cos_runtime::websocket`) — RFC 6455 client over `tungstenite`. Browser-style `WebSocket::connect`/`send_text`/`send_binary`/`close`/`poll_events`, `ReadyState` enum, queued events for reactive frame loops.
  - **IndexedDB** (`w3cos_runtime::indexed_db`) — object stores with key paths, auto-increment, indexes, and transactions. Backed by `~/.w3cos/indexeddb/<name>.json` so data survives restarts. Mirrors `IDBDatabase`/`IDBTransaction`/`IDBObjectStore`.
- **w3cos Platform APIs** — bridges previously missing Electron-class capabilities:
  - **`w3cos.dialog`** (`w3cos_runtime::dialog`) — native open / open-multi / open-directory / save / message dialogs via `rfd` (XDG Portal / GTK / Cocoa / Win32). Non-blocking `DialogReceiver<T>`.
  - **`w3cos.ipc`** (`w3cos_runtime::ipc`) — typed length-prefixed JSON message bus over Unix Domain Sockets (Linux/macOS) or TCP loopback (Windows). Multi-client `IpcServer` with `broadcast` / `send_to`, `IpcClient` with reader+writer worker threads.
  - **`w3cos.menu`** (`w3cos_runtime::menu`) — application menu bar + context menu data model with `MenuItem`/`MenuItemKind` (Normal/Separator/Checkbox/Radio), accelerators, roles, and a global `MenuEvent` queue.
- **AI Bridge end-to-end** (#14) — runtime now installs a `ScreenshotProvider` backed by the new `frame_cache` module. The CPU renderer caches each frame; the AI Bridge `/screenshot` endpoint returns a PNG-encoded snapshot of the latest frame instead of a stub error response.
- **Framework-neutral AOT path** — npm/CJS dependencies are bundled before W3COS compiles the application through its generic JavaScript and DOM runtime.
- **`w3cos-rn-compat` crate updates** — React Native mapping now exports `View` / `Text` / `TouchableOpacity` / `Pressable` / `ScrollView` / `SafeAreaView` / `Image` / `TextInput` / `FlatList` / `StatusBar` / `ActivityIndicator` / `Button` / `Switch` plus `StyleSheet.create` and `use_state`, fulfilling issue #19.
- README badges (CI, License, Rust version)
- CODE_OF_CONDUCT.md (Contributor Covenant v2.1)
- SECURITY.md (vulnerability reporting policy)
- PR template and Issue templates (Bug Report, Feature Request)
- GitHub Actions workflow for ISO builds (manual + tag trigger)
- ISO build instructions in README

### Changed
- AOT string-scan entries keep numeric companion parameters unboxed, unboxed `>>>` uses `ToUint32`, integral `%` skips `fmod` on the common range, and ASCII `charCodeAt` reuses the cached UTF-16 length so computed-style string reads and scanners do less work per character.
- `w3cos-runtime` no longer treats `tungstenite` as feature-gated; it is now a base dependency shared between the WebSocket client and the DevTools server.
- `w3cos-ai-bridge::server::start` retained for backwards compatibility; new `start_with_provider(port, Arc<dyn ScreenshotProvider>)` lets hosts plug in custom screenshot capture (the runtime supplies a `FrameCacheScreenshot` provider automatically when the `ai-bridge` feature is enabled).

### Fixed
- Linux `rfd` 0.15.4 `xdg-portal` builds enable the required `tokio` feature so `cargo check --workspace` compiles on current crates.io.
- ReadableStream / FileSystem async iterators publish `__w3cos_symbol_async_iterator` so compiled `for await...of` matches the W3IR protocol (the camelCase alias remains).
- Compiled jsdom SubtleCrypto smoke now exercises an unimplemented operation (`sign`); `digest` is implemented and no longer rejects.
- AI PR Review workflow writes a single `test_count=` line when `grep -c` finds zero tests (avoids GitHub Actions `Invalid format '0'`).
- `libc::mq_attr` initialization no longer names the removed `__pad` field (current `libc` / rustc 1.97).
- README screenshot now renders as inline image instead of text link

## [0.1.0] - 2025-03-17

### Added
- **w3cos-std**: Component, Style, Color, Dimension (rem/em/vw/vh), BoxShadow, Transform2D, Transition, Easing
- **w3cos-dom**: W3C DOM API — Document, Element, Node arena, Events (click/mouse/key/focus/scroll), querySelector, classList, CSSStyleDeclaration
- **w3cos-a11y**: Accessibility tree generation from DOM (ARIA roles, AI-friendly flatten)
- **w3cos-ai-bridge**: AI agent interface — DOM access, a11y API, annotated screenshot, permission system
- **w3cos-compiler**: TypeScript/JSON parser with Rust code generation (Column, Row, Text, Button, Box)
- **w3cos-runtime**: Layout engine (Taffy 0.9 — Flexbox, Grid, Block, position), 2D rendering (tiny-skia), native windowing (winit), mouse event handling
- **w3cos-cli**: `w3cos build` and `w3cos run` commands
- 4 example applications: hello, counter, dashboard, showcase
- Buildroot configuration for bootable x86_64 ISO
- QEMU run script
- Dockerfile (multi-stage build)
- DevContainer configuration (Codespaces support)
- ARCHITECTURE.md, ROADMAP.md, CONTRIBUTING.md, ISSUES.md
- CI workflow (cargo check, clippy, test, fmt)
