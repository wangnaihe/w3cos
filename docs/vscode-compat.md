# VS Code Compatibility — Gap Analysis

This document maps the full gap between W3C OS platform capabilities and what is required to run VS Code (Code-OSS) as a native W3C OS application. It separates responsibilities into **platform provides** (W3C OS) and **application adapts** (VS Code).

## 1. VS Code Architecture

VS Code is built on Electron, which bundles Chromium + Node.js. It runs as three cooperating processes:

```
┌─────────────────────────────────────────────────────────┐
│  Electron                                               │
│                                                         │
│  ┌──────────────┐  IPC  ┌────────────────────────────┐  │
│  │ Main Process │◄─────►│ Renderer Process            │  │
│  │ (Node.js)    │       │ (Chromium: DOM + CSS + V8)  │  │
│  │              │       │ Monaco Editor, UI panels,   │  │
│  │ File system  │       │ tree views, tabs, status    │  │
│  │ Processes    │  IPC  │ bar, terminal (xterm.js)    │  │
│  │ Menus/Dialog │◄─────►├────────────────────────────┤  │
│  │ Window mgmt  │       │ Extension Host              │  │
│  │ OS bridge    │       │ (Node.js sandbox)           │  │
│  │              │       │ LSP clients, DAP clients,   │  │
│  └──────────────┘       │ 40K+ extensions             │  │
│                         └────────────────────────────┘  │
└─────────────────────────────────────────────────────────┘
```

### Replacement Mapping

| VS Code dependency | Role | W3C OS replacement |
|--------------------|------|--------------------|
| Chromium | DOM, CSS, rendering, V8 | w3cos-runtime (Taffy + Vello + winit) + w3cos-dom |
| Node.js | File system, processes, network | W3C standard APIs + w3cos system APIs |
| Electron | Window management, IPC, system dialogs, menus | w3cos platform APIs |
| V8 JIT | JavaScript execution | w3cos TS-to-Rust AOT compiler + w3cos-core runtime |

---

## 2. W3C OS Platform Must Provide

These are capabilities the **platform** must implement. They are not VS Code-specific; any complex web application expects them.

### 2.1 DOM / CSS / Rendering (replacing Chromium)

| Standard | API | Current Status | Priority | Notes |
|----------|-----|----------------|----------|-------|
| DOM Core | document.createElement, appendChild, removeChild, replaceChild, cloneNode, insertBefore | Done (w3cos-dom) | P0 | Foundation for everything |
| DOM Core | querySelector, querySelectorAll, getElementById, getElementsByClassName | Partial | P0 | Runtime queries support #id/.class/tag only; no compound/pseudo |
| DOM Core | textContent, innerHTML (read-only), parentNode, childNodes, nextSibling | Partial | P0 | innerHTML read missing (outer_html exists) |
| DOM Core | setAttribute, getAttribute, removeAttribute, dataset | Done | P0 | |
| DOM Core | classList (add, remove, toggle, contains) | Have | Done | |
| DOM Events | addEventListener, removeEventListener, dispatchEvent | Done | P0 | 3-phase capture/target/bubble |
| DOM Events | MouseEvent, KeyboardEvent, FocusEvent, InputEvent, WheelEvent, PointerEvent | Done | P0 | |
| DOM Events | CompositionEvent (IME input) | Done (winit IME) | P1 | CJK input support |
| DOM Events | CustomEvent | Done | P1 | Event::custom with detail |
| CSSOM | element.style read/write, getComputedStyle() | Done (runtime) | P0 | Runtime cascade over `<style>`, adopted sheets and inline style; `setProperty` priority, `getPropertyPriority`, CSSOM `cssText` serialization; box/text longhands and `--custom` read back from getComputedStyle (M3 item 22, `examples/electron-dom-gaps`) |
| CSSOM | CSSStyleSheet, adoptedStyleSheets | Done (runtime) | P2 | Constructable sheets (`replaceSync`/`replace`/`insertRule`/`deleteRule`) join the cascade when adopted and restyle on edit; `document.styleSheets` follows tree order. Shadow-root `adoptedStyleSheets` not yet |
| CSS Flexbox | Full spec | Have (Taffy) | Done | |
| CSS Grid | Full spec | Have (Taffy) | Done | |
| CSS Position | relative, absolute, fixed, sticky | Have | Done | |
| CSS Text | text-align, text-decoration, white-space, word-break, text-overflow, line-height, letter-spacing | Done | P0 | Code rendering depends on this |
| CSS Text | font-family, font-weight, font-style, @font-face | Done | P0 | FontRegistry with weight/style resolution |
| CSS Overflow | overflow: hidden/scroll/auto with native scrollbars | Partial | P1 | Scrolling works (kinetic/fling); no visible scrollbar UI |
| CSS Color | rgba(), hsla(), currentColor, CSS variables (var(--x)) | Partial | P1 | rgba/hsla only in canvas2d; var() compile-time, same-block only |
| CSS Selectors | :hover, :focus, :active, :focus-within, :first-child, :last-child, :nth-child, [attr] selectors | Partial | P1 | Compile-time stylesheet matching done; no :focus-within; runtime querySelector lacks them |
| CSS Transitions | transition property | Have | Done | |
| CSS Animations | @keyframes, animation property | Parsed only | P2 | KeyframeAnimation parsed, never executed |
| CSS calc() | calc(100% - 20px) | Partial | P2 | px-only evaluator |
| CSS Custom Props | var(--color), :root definitions | Done (runtime) | P1 | Runtime cascade inherits `:root` / ancestor values; inline `setProperty('--x')` / `removeProperty` re-resolve |
| CSS z-index | Stacking context | Have | Done | |
| CSS box-shadow | Multi-layer | Have | Done | |
| CSS border | border-width, border-style, border-color (per-side) | Partial | P1 | Uniform border only; sides collapsed |
| CSS transform | translate, scale, rotate | Have | Done | |
| Canvas 2D | CanvasRenderingContext2D (fillRect, strokeRect, drawImage, fillText, measureText) | Done | P1 | Full path API, ImageData, line styles, transforms |
| Selection API | window.getSelection(), Range, Selection | Done | P0 | 564-line selection.rs |
| Clipboard API | navigator.clipboard.readText/writeText | Done | P1 | + ClipboardItem MIME roundtrip |
| Drag and Drop | dragstart, dragover, drop, DataTransfer | Partial | P2 | `DataTransfer`/`DragEvent` match Chromium (format aliases, `effectAllowed`/`dropEffect` modes, default `draggable`); no native OS drag source/target yet |
| ResizeObserver | Element resize monitoring | Done | P1 | observers.rs |
| MutationObserver | DOM change monitoring | Done | P2 | observers.rs |
| IntersectionObserver | Visibility detection | Done | P2 | observers.rs |
| requestAnimationFrame | Frame-synced callbacks | Done | P1 | timers.rs + frame loop |
| matchMedia | Media query matching | Done | P3 | min/max-width, prefers-color-scheme |
| window.scrollTo | Programmatic scrolling | Done | P1 | window/element `scrollTo`/`scrollBy` (relative), `scrollWidth`/`clientHeight` net of borders |

### 2.2 JavaScript / TypeScript Runtime (replacing V8)

| Capability | Specifics | Current Status | Priority |
|------------|-----------|----------------|----------|
| Primitive types | number, string, boolean, null, undefined, bigint, symbol | AOT compile (no bigint/symbol) | Partial |
| Object model | Object, Array, Map, Set, WeakMap, WeakSet, WeakRef | w3cos-core Value | Partial (Map string-keyed stub; no Weak*) |
| Proxy / Reflect | All 13 handler traps | w3cos-core Proxy | Done (Proxy); Reflect: None |
| async/await | async fn, Promise, Promise.all/race/allSettled/any | Compiled to tokio | Partial (no Promise objects/.then; all/race only) |
| Error handling | try/catch/finally, Error/TypeError/RangeError | Broken | P0 (throw → panic!, catch discarded — in progress) |
| Closures | Captured variables with Rc<RefCell<T>> | Compiled | Done |
| Class system | extends, super, static, getters/setters, #private | In progress (ESM path) | P0 (see docs/monaco-gap-report.md) |
| Module system | import/export (ESM static) | Compile-time | Done (incl. export *, namespace imports pending) |
| Dynamic import | import("./module") | None | P2 |
| RegExp | Full JS regex spec (named groups, lookbehind, unicode) | None | P1 |
| Timers | setTimeout, setInterval, clearTimeout, clearInterval | Rust-level done | P0 (JS globals pending) |
| JSON | JSON.parse, JSON.stringify | None | P0 |
| console | console.log, console.error, console.warn, console.time | Compiled to println! | Partial |
| TextEncoder/Decoder | UTF-8/UTF-16 encoding | Done (Rust level) | P1 (JS global wiring pending) |
| URL / URLSearchParams | URL parsing and manipulation | None | P2 |
| Intl | NumberFormat, DateTimeFormat, Collator | None | P3 |
| structuredClone | Deep clone | None | P3 |
| queueMicrotask | Microtask scheduling | None | P2 |
| EventTarget | Base class for event dispatching | Partial (DOM events only) | P1 |
| AbortController | Request/operation cancellation | None | P2 |

### 2.3 System APIs (replacing Node.js + Electron)

#### W3C / WHATWG Standard APIs

| Standard | API | Replaces | Current Status | Priority |
|----------|-----|----------|----------------|----------|
| Fetch API | fetch(), Request, Response, Headers | Node.js http/https | Done (fetch + fetch_async; Request/Headers as classes pending) | P0 |
| File System Access | showOpenFilePicker, FileSystemFileHandle, read/write | Node.js fs | Partial (desktop GUI pickers via `host-file-picker`; OPFS/handles and w3cos.fs path API done; cross-process observation pending) | P0 |
| Web Workers | new Worker(), postMessage, SharedWorker | Node.js worker_threads | Done (Rust-closure workers + SharedWorker ports) | P1 |
| WebSocket | new WebSocket(), onmessage, send | Node.js ws / net | Done (tungstenite RFC 6455) | P1 |
| Storage | localStorage, sessionStorage | Electron Store | Done localStorage (JSON persistence); sessionStorage: None | P1 |
| IndexedDB | Structured data storage | Node.js sqlite / json files | Prototype only (sync Rust/JSON backend; standard global, request events and atomic transactions pending) | P2 |
| Notifications | new Notification() | Electron Notification | Have (notify-rust) | P2 |
| WHATWG Streams | ReadableStream, WritableStream, TransformStream | Node.js stream | Partial (ReadableStream only) | P1 |
| WHATWG Encoding | TextEncoder, TextDecoder | Node.js Buffer | Done | P1 |
| WHATWG URL | URL, URLSearchParams | Node.js url | None | P2 |

#### w3cos Platform APIs (non-standard, custom)

These have no W3C equivalent but are necessary for desktop applications. Designed as `w3cos.*` namespace APIs.

| API | Purpose | Replaces | Current Status | Priority |
|-----|---------|----------|----------------|----------|
| w3cos.process.spawn() | Launch child processes, pipe stdin/stdout | Node.js child_process | Done | P0 |
| w3cos.process.exec() | Run command and capture output | Node.js child_process.exec | Done | P0 |
| w3cos.pty.create() | Pseudo-terminal for interactive shells | node-pty | Done (Unix) | P0 |
| w3cos.window.create() | Open new application windows | Electron BrowserWindow | Done (WindowManager model) | P1 |
| w3cos.window.close() | Close windows programmatically | Electron BrowserWindow.close | Done | P1 |
| w3cos.dialog.showOpen() | Native file open dialog | Electron dialog.showOpenDialog | Done (rfd) | P1 |
| w3cos.dialog.showSave() | Native file save dialog | Electron dialog.showSaveDialog | Done (rfd) | P1 |
| w3cos.dialog.showMessage() | Message box | Electron dialog.showMessageBox | Done (rfd) | P2 |
| w3cos.shell.openExternal() | Open URL in default browser | Electron shell.openExternal | None | P2 |
| w3cos.shell.showInFolder() | Reveal file in file manager | Electron shell.showItemInFolder | None | P2 |
| w3cos.ipc.send() | Inter-process communication | Electron ipcMain/ipcRenderer | Done (UDS/TCP JSON bus) | P1 |
| w3cos.ipc.on() | IPC event listener | Electron ipcMain.on | Done | P1 |
| w3cos.menu.setApp() | Application menu bar | Electron Menu.setApplicationMenu | Done (self-drawn) | P2 |
| w3cos.menu.showContext() | Context menu | Electron Menu.popup | Done | P2 |
| w3cos.tray.create() | System tray icon | Electron Tray | Partial — `navigator.w3cos.tray.show` (not the Electron `Tray` class) | P3 |
| w3cos.env.get() | Environment variables | Node.js process.env | Done | P1 |
| w3cos.path.join() | Path manipulation | Node.js path | Done | P1 |
| w3cos.os.platform() | OS information | Node.js os | Partial (sysinfo in process.rs) | P2 |
| w3cos.fs.watch() | File system watcher | Node.js fs.watch / chokidar | Done (notify) | P1 |

---

## 3. VS Code Must Adapt

These are changes **VS Code's codebase** needs to make. They are application-level concerns, not platform standards.

| VS Code Module | Current Dependency | Adaptation Strategy | Effort |
|----------------|--------------------|---------------------|--------|
| `vs/base/parts/ipc` | Electron ipcMain / ipcRenderer | Replace with w3cos.ipc API calls | Medium |
| `vs/code/electron-main` | Electron app, BrowserWindow, Menu, dialog | Replace with w3cos.window, w3cos.dialog, w3cos.menu | Large |
| `vs/platform/files` | Node.js fs, path | Replace with W3C File System Access API + w3cos.path | Large |
| `vs/platform/terminal` | node-pty + xterm.js | xterm.js renders via DOM (keep); node-pty replaced by w3cos.pty | Medium |
| `vs/platform/request` | Node.js http/https | Replace with W3C Fetch API | Small |
| `vs/workbench/services/search` | ripgrep via child_process | Call rg via w3cos.process.spawn() | Small |
| `vs/editor/browser` (Monaco) | DOM + Canvas 2D + requestAnimationFrame | No change needed if platform DOM/Canvas is complete | Small |
| `vs/workbench/contrib/scm` (Git) | git CLI via child_process | Call git via w3cos.process.spawn() | Small |
| `vs/workbench/services/extensions` | Extension host (separate Node.js process) | Run in w3cos Worker or w3cos.process with TS runtime | Very Large |
| `vs/platform/native` | Native modules (.node via node-gyp): spdlog, native-keymap, nsfw | Replace with Rust FFI equivalents or pure-TS alternatives | Medium |
| `vs/base/browser/dom` | Direct DOM manipulation | No change if platform DOM is W3C-compliant | None |
| `vs/platform/configuration` | Node.js fs reading JSON settings | Replace with File System Access API | Small |
| `vs/platform/contextkey` | Context key service for keybindings | Pure TS logic, no platform dependency | None |
| Title bar / System tray | Electron-specific frameless window APIs | Use w3cos.window title/frame APIs or custom title bar | Small |
| Auto-update | Electron autoUpdater | Replace with w3cos package manager or remove | Small |
| Crash reporter | Electron crashReporter | Replace with w3cos error reporting or remove | Small |

### Adaptation Layer Strategy

Rather than forking VS Code and modifying every import, the practical approach is a **shim layer**:

```
┌─────────────────────────────────────────┐
│  VS Code Source (mostly unchanged)      │
├─────────────────────────────────────────┤
│  @electron/shim → w3cos platform APIs   │  ← Thin adapter
│  @node/shim    → W3C standard APIs      │  ← Thin adapter
├─────────────────────────────────────────┤
│  W3C OS Platform                        │
└─────────────────────────────────────────┘
```

Two shim packages intercept Electron and Node.js imports and redirect them to w3cos equivalents. This minimizes VS Code fork divergence.

---

## 4. Phased Roadmap

### Phase A — Render VS Code UI (3-6 months)

Goal: VS Code's workbench layout renders correctly as a static UI.

Platform work:
- [ ] Complete DOM Core API (createElement, appendChild, removeChild, insertBefore, cloneNode)
- [ ] Complete DOM Events (full MouseEvent, KeyboardEvent, PointerEvent, InputEvent)
- [ ] CSS Text properties (text-align, white-space, line-height, text-overflow, font-family)
- [ ] CSS Selectors engine (:hover, :focus, .class, #id, [attr])
- [ ] CSS Custom Properties (var(--color)) — VS Code themes depend on this
- [ ] Selection API (window.getSelection, Range)
- [ ] Canvas 2D context (fillRect, fillText, measureText, drawImage)
- [ ] GPU rendering (Vello + wgpu) — CPU cannot handle VS Code's DOM volume
- [ ] setTimeout / setInterval / requestAnimationFrame
- [ ] JSON.parse / JSON.stringify
- [ ] ESM module system (static import/export)

VS Code work:
- [x] Create @electron/shim stub (window creation, basic lifecycle) — `@w3cos/electron`, see `docs/W3COS_ELECTRON.md`
- [ ] Identify and stub Node.js fs calls for initial render

### Phase B — Code Editing Works (+6 months)

Goal: open a file, edit code with syntax highlighting, save, use terminal.

Platform work:
- [ ] W3C File System Access API (read, write, directory listing)
- [ ] w3cos.process.spawn() / exec() (run git, ripgrep, LSP servers)
- [ ] w3cos.pty.create() (terminal emulator backend)
- [ ] W3C Fetch API (extension marketplace, remote connections)
- [ ] Web Workers (extension host process v1)
- [ ] ResizeObserver
- [ ] RegExp (full JS spec)
- [ ] TextEncoder / TextDecoder
- [ ] localStorage
- [ ] w3cos.fs.watch() (file change detection)
- [ ] w3cos.env / w3cos.path

VS Code work:
- [ ] Wire file service to File System Access API via @node/shim
- [ ] Wire terminal to w3cos.pty
- [ ] Wire search service to w3cos.process (ripgrep)
- [ ] Wire SCM to w3cos.process (git)
- [ ] Extension host running in Worker with limited API surface

### Phase C — Extension Ecosystem (+6-12 months)

Goal: popular extensions (Prettier, ESLint, GitLens, language packs) work.

Platform work:
- [ ] w3cos.ipc (multi-process communication)
- [ ] w3cos.window (multi-window support)
- [ ] w3cos.dialog (open/save/message dialogs)
- [ ] w3cos.menu (application menu, context menu)
- [ ] WebSocket API (LSP over WebSocket, live share)
- [ ] Dynamic import()
- [ ] IntersectionObserver (virtual list performance)
- [ ] Drag and Drop API
- [ ] CSS @keyframes animation
- [ ] CSS calc()
- [ ] IndexedDB (extension storage)
- [ ] AbortController

VS Code work:
- [ ] Full @electron/shim (dialog, menu, shell, tray)
- [ ] Extension host with complete VS Code Extension API surface
- [ ] Native module replacements (spdlog → Rust logger, nsfw → w3cos.fs.watch)
- [ ] Marketplace integration via Fetch API

---

## 5. Architecture Boundary

```
┌─────────────────────────────────────────────────────────────┐
│  VS Code Application Layer                                  │
│  (VS Code adapts this layer to W3C OS APIs)                 │
│                                                             │
│  ┌───────────┐ ┌───────────┐ ┌───────────┐ ┌────────────┐  │
│  │ Monaco    │ │ Workbench │ │ Extension │ │ @electron/ │  │
│  │ Editor    │ │ UI        │ │ Host      │ │ shim       │  │
│  └─────┬─────┘ └─────┬─────┘ └─────┬─────┘ └──────┬─────┘  │
├────────┼─────────────┼─────────────┼──────────────┼────────┤
│  W3C OS Platform Layer                                      │
│  (W3C OS provides everything below this line)               │
│                                                             │
│  ┌─────────────────────────────────────────────────────┐    │
│  │ W3C Standard APIs                                   │    │
│  │ DOM · CSS · Events · Canvas · Fetch · WebSocket     │    │
│  │ Workers · Storage · File System Access · Clipboard  │    │
│  │ Selection · Observers · Streams · Encoding          │    │
│  ├─────────────────────────────────────────────────────┤    │
│  │ w3cos Platform APIs (non-standard)                  │    │
│  │ w3cos.process · w3cos.pty · w3cos.window            │    │
│  │ w3cos.dialog · w3cos.ipc · w3cos.menu · w3cos.env   │    │
│  │ w3cos.fs.watch · w3cos.path · w3cos.shell           │    │
│  ├─────────────────────────────────────────────────────┤    │
│  │ w3cos Runtime Engine                                │    │
│  │ TS/JS AOT Compiler · Taffy Layout · Vello Renderer  │    │
│  │ winit Windowing · fontdue/Parley Text               │    │
│  ├─────────────────────────────────────────────────────┤    │
│  │ Linux Kernel                                        │    │
│  │ Drivers · FS · Network · Process · PTY              │    │
│  └─────────────────────────────────────────────────────┘    │
└─────────────────────────────────────────────────────────────┘
```

---

## 6. What We Intentionally Exclude

These Chromium/Web features are **not** needed and will not be implemented:

| Feature | Reason |
|---------|--------|
| `document.write()` | Not AOT-compatible, security risk |
| `eval()` / `new Function()` | Not AOT-compatible |
| `innerHTML` (write) | XSS risk, not needed with DOM API |
| `<iframe>` | No cross-origin isolation needed |
| `float` layout | Legacy; Flexbox/Grid covers all use cases |
| Service Workers | No browser cache layer |
| WebRTC | Not needed for desktop IDE |
| WebGL / WebGPU (full spec) | Canvas 2D sufficient; rendering uses Vello directly |
| Cookie API | No HTTP document model |
| History API / Navigation | Single-page app, no URL routing |
| `<form>` submission | No HTTP form model |

---

## References

- [ARCHITECTURE.md](../ARCHITECTURE.md) — W3C OS system architecture
- [ROADMAP.md](../ROADMAP.md) — Current development roadmap
- [VS Code source](https://github.com/microsoft/vscode) — Code-OSS repository
- [Electron API docs](https://www.electronjs.org/docs/latest/api/app) — APIs that need shimming
