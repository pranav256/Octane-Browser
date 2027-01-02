# Volteia Browser

<img src="resources/volteia-wordmark.svg" alt="Volteia. Now accepting humans." width="432" height="176">

A Rust desktop browser for people and AI agents, built on Servo, with vertical tabs, spaces and an optional assistant. The active branch is `rust-rewrite`. The original Python/PyQt browser remains on `python-legacy` and in the unchanged `main` history.

**Experimental Servo migration:** The active Rust application embeds pinned [Servo 0.10.0](https://servo.org/) directly. Native chrome/page composition, the authenticated bridge, approvals, pointer/IME input, tab state retention and split-pane focus run in an isolated hidden Windows fixture. WebView2 was rejected as the product architecture; the previous source and executable are preserved under `.runtime/`.

Servo 0.10.0 does not provide its built-in renderer sandbox on Windows. Qualification uses local fixture content; general browsing is not qualified. Full uBlock Origin, the Servo download pipeline, autoplay and persistent tab mute enforcement remain unfinished. The old WebView2 results below do not qualify those features on Servo.

## Build and exercise Servo

For engine development, keep the [Servo fork](https://github.com/pranav256/servo-agent-browser) in `servo/` at the Volteia root. It has its own Git history (`git -C servo status`). A fresh Volteia clone does not include this folder. The application builds against `servo/components/servo`. Use fork revision `c912346c9e5730c96254cd371cf10a5eae529c32`, which the build checks in `build.rs`. Run `scripts\servo.cmd run -- --version` after a debug build to check the compiled checkout revision with the runtime on PATH. Local source edits can change behavior without changing that revision.

Use an x64 MSVC Rust toolchain, Visual Studio C++ Build Tools with CMake/Ninja, and LLVM containing `clang-cl.exe`, `lld-link.exe` and `libclang.dll`. The local wrapper uses the verified portable LLVM installation at `.runtime/llvm/bin`; set `VOLTEIA_LLVM` to an equivalent installation elsewhere. It sets compiler paths only for that command, defaults to two build jobs and writes to `target/servo`. Keep one heavy build running at a time and use `-j 1` when memory is tight.

GStreamer media support is enabled in the application dependency. The wrapper uses the Windows SDK installed by Servo bootstrap at `servo/target/dependencies/gstreamer/1.0/msvc_x86_64`. Set `GSTREAMER_1_0_ROOT_MSVC_X86_64` to use another matching SDK. A portable package also needs its media DLLs beside the executable. `launch/01-make-servo-operational/stage_media_volteia.py` stages the audited runtime archive and checks the binary against the required `--servo-revision`. Enabling this backend does not establish YouTube playback or general browsing readiness.

```bat
scripts\servo.cmd build --release
scripts\servo.cmd test --lib --bins
scripts\servo.cmd test --test servo-native
scripts\servo.cmd clippy --all-targets -- -D warnings
scripts\servo.cmd fmt --check
```

The application is `target/servo/release/volteia-browser.exe`. The development executable under `target/servo/debug` is for debugging. The harness-free `servo-native` target dispatches Servo content subprocesses before running the fixtures. It checks default protected startup with a restored web tab and a launch address, then uses the production Settings controls to resume the paused page. It also checks that unchanged chrome lists retain their controls and changed data refreshes them. The broader browsing fixture uses a separate temporary profile with protection disabled and tests the temporary protection gate through enable/disable/re-enable cycles. No fixture operates the user's browser window or profile. To run only startup recovery, use `scripts\servo.cmd test --test servo-native -- --startup-only`.

For isolated diagnostics, use `--ui-refresh-only`, `--memory-cycles-only`, or `--performance-only <label>` after the test separator. Performance reports measure native input handling and paint/present time, excluding physical input and display scanout; the memory sample includes the application and content descendants. The diagnostic budgets are provisional local targets. Use the same build, workload and host conditions for comparisons; these fixtures do not establish savings against another browser.

The native receipts are `artifacts/servo-startup-verification.json` and `artifacts/servo-native-workflow-verification.json`; composed framebuffer captures use `artifacts/servo-native-{state}-{width}.png` at 1024/1440 logical pixels. Native input is injected through the production event handler; this does not qualify physical keyboard input or native dialogs. Approval controls are activated by fixture JavaScript.

The approved original Volteia mark is in `resources/volteia-logo.svg` and embedded in the interface. The full wordmark and tagline are in `resources/volteia-wordmark.svg`. Run `python scripts/build-icon.py` to regenerate the PNG, seven Windows icon sizes from 16 to 256 pixels, and repository social image. Icon generation uses an installed Chrome, Edge or Brave browser as development tooling. Pass its path with --browser when needed. The application runs on Servo.

## Current protection and memory behavior

Protection defaults to enabled. Because full uBlock is unavailable on Servo, enabled protection prevents page creation and blocks new page/global resource requests instead of claiming active filtering. The native fixture checks that blocked fetches never reach its server, that disabling allows its control, and re-enabling blocks it again. Existing transfers and open sockets are not qualified for cancellation. The bundled upstream uBlock ZIP, source notice and GPL license remain in `resources/`; the extension is not installed or executed by this engine.

Protected saved tabs and launch addresses keep the browser open with a **Browsing is paused** explanation. **Browser settings** opens the blocking preference; turning **Ad and tracker blocking** off and saving resumes the selected page without re-entering its address. This is an explicit choice to browse without filtering. Other restored tabs stay dormant until selected.

Restored background tabs do not create renderer surfaces until selected. Loaded background pages use Servo's native hiding and retain their DOM/drafts. A local timer probe verifies fewer callbacks over equal foreground/background intervals; this is not full suspension or a measured RAM reduction. Both split panes remain visible. The native receipt distinguishes these checks from unfinished real-site, media and memory requirements.

The fixture invokes `scripts/measure-memory.ps1` for one loaded page, two loaded split pages, and the same two pages with one hidden. These are short samples of an unoptimized build on local content. Each report includes the root and all current content descendants, excluding the measurement helper. Private working set, total working set and private committed bytes are reported separately. Total working set can double-count shared pages; committed bytes are not resident RAM. No real-site, release-build or long-session savings claim follows from these samples.

```powershell
powershell -NoProfile -File scripts/measure-memory.ps1 -RootProcess <PID> -RuntimeVersion 'Servo 0.10.0'
```

The prior browser profile format and optional assistant/MCP configuration below remain in use. Website engine storage now lives in the profile's `servo` directory; prior WebView2 cookies and sessions have not been migrated. No release, push or deployment is implied by this local build.

<details>
<summary>Historical WebView2 implementation and qualification — not current Servo behavior</summary>

## Run

Install Rust 1.100 or newer with the MSVC toolchain and [WebView2 Evergreen Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/). From the repository:

```sh
cargo run
cargo run -- https://www.wikipedia.org/
cargo build --release
```

The executable is `target/release/octane-browser.exe`. It embeds its interface assets; no Node server, Python environment or downloaded Servo runtime is needed. Keep the WebView2 runtime installed.

The browser includes address/search navigation, back/forward/reload, vertical tabs, tab pinning/reordering, up to six spaces, searchable history/bookmarks, recently closed tabs, split view, find, page zoom, tab muting and duplication, downloads, a command palette and an assistant sidebar. Spaces group tabs and share cookies; they are not separate identities. Page tools also move tabs between spaces. Both split panes stay awake; selecting a third tab replaces the focused pane. Opening a new tab, reopening a closed tab, changing spaces or navigating Home closes split view.

Settings persist search choice, ad blocking, memory saver, assistant visibility, recent-page visibility and autoplay preference. Autoplay changes apply after restarting Octane because all views share one browser process configuration. DuckDuckGo is the default; Brave Search, Google, Bing, Startpage and Wikipedia are available. Local `!g`, `!b`, `!w`, `!br` and `!ddg` prefixes choose an engine for one search. Typing does not fetch search suggestions. Disabling the assistant stops its task and hides its controls; external MCP mutations still require visible approval. There are no feeds, sponsored suggestions, rewards, required accounts or automatic AI tasks.

| Shortcut | Action |
| --- | --- |
| Ctrl+L | Focus address |
| Ctrl+K | Command palette |
| Ctrl+T / Ctrl+W | New / close tab |
| Ctrl+Tab / Ctrl+Shift+Tab | Next / previous tab |
| Ctrl+R or F5 | Reload |
| Ctrl+D | Toggle bookmark |
| Ctrl+Shift+T | Reopen the last closed tab |
| Ctrl+F | Find in the focused page |
| Ctrl+J | Downloads |
| Ctrl++ / Ctrl+- / Ctrl+0 | Zoom in / out / reset |

## Ad and tracker protection

Octane bundles the original, unmodified [uBlock Origin 1.77.4](https://github.com/gorhill/uBlock/tree/1.77.4) Chromium extension. It extracts once into the profile, installs through WebView2, and waits for its filtering engine to become ready before showing pages. Startup failure leaves pages paused and displays an error. Save Settings to retry, or turn protection off to browse without the extension. The shield shows status and opens uBlock's own dashboard for filter lists and site exceptions. Disabling and re-enabling blocking takes effect across the shared profile.

The upstream ZIP, SHA256, source reference and GPL license are retained in `resources/`. `scripts/setup-ublock.ps1` verifies the official download when reproducing the bundle. Filter lists use uBlock's own updater; updating the bundled extension requires a new Octane build. Full uBlock uses Manifest V2: it works on the exercised WebView2 runtime, but future runtime support must be checked. This is the bundled extension integration; arbitrary extension installation is not implemented.

An isolated native check exercises the real extension and a local HTTP server:

```sh
cargo run --example protection_probe
```

It verifies that a custom-filtered script never reaches the server, an allowed control executes, disabling restores the request, and re-enabling blocks it again. The same fixture checks native find results, zoom-factor readback and mute/unmute. Its custom filter is written only to a temporary test profile.

## Downloads

Each download asks for a destination with the Windows Save dialog and overwrite confirmation. Downloads shows progress, cancellation and interruption details; completed files have a **Show in folder** action. Files never open automatically. Clearing finished entries removes only the list records. The list is session-only, keeps at most 100 entries and allows eight active transfers. Full destination paths stay out of the HTML interface and saved browser profile.

Closing the source tab keeps its native view hidden until the transfer finishes, then releases it. It requests background suspension during that time; this can retain more memory than a tab without a download. Closing Octane while transfers are active opens Downloads and asks you to finish or cancel them first. Transfers do not continue after the application exits. Interrupted downloads must be started again from their original page; pause/resume and persistent download history are not implemented.

An isolated hidden native fixture exercises the real WebView2 transfer path without opening a Save dialog or Explorer:

```sh
cargo run --example download_probe
```

It verifies declining a destination, exact saved bytes at a Unicode path, cancellation before the complete payload is sent, a truncated response, completion after the source view closes, release of the retained view and clear-list file preservation. The fixture chooses destinations directly; the actual native picker and Explorer action still need manual qualification. The rendered Downloads controls were separately checked at 1024 and 1440 CSS pixels with simulated IPC, including keyboard/focus behavior, long filenames, 100 entries and draft preservation during progress updates.

## Memory and profile

RAM usage is a primary requirement. Restored tabs load when selected. Finished background pages request native suspension and a low-memory target; selecting a tab resumes its existing DOM and form state. Pages still loading can finish first. The runtime can decline suspension for active workloads. Octane does not disable the renderer sandbox or site isolation, and does not silently unload tabs with drafts. Chrome and pages share one WebView2 user-data directory and its associated process group.

State and website storage live in `%LOCALAPPDATA%/OctaneBrowser` by default. Set `OCTANE_PROFILE_DIR` before launch for a separate profile. Only one browser can write a profile at once. On the first launch, existing version-1 `history.json` and `bookmarks.json` in the working directory are imported without changing the originals. Invalid or unsupported profile files cause a startup error instead of being overwritten. Limits are 256 tabs, 2,000 history entries, 2,000 bookmarks and 30 recently closed entries. The 4 MiB serialized-profile limit is checked before replacing the last saved profile. Reopening a destroyed tab restores its URL, title, pin and space with a new identifier; it does not restore the destroyed page's form or JavaScript state.

Measure the running browser and all its child processes:

```powershell
powershell -NoProfile -File scripts/measure-memory.ps1
```

The report distinguishes private working set (resident private RAM), total working set (shared pages may be counted repeatedly), and private committed bytes (not all resident RAM). It excludes unrelated browsers. A reproducible synthetic comparison is available with `cargo run --example memory_probe -- baseline`, `cargo run --example memory_probe -- saving` and `cargo run --example memory_probe -- saving-blocker`: each hidden native fixture loads eight pages with 12 MiB allocations plus the complete chrome, prints its root PID, and accepts `verify` on stdin to assert that drafts and allocations survive. The last mode waits for the full bundled blocker before loading pages. Run the measurement script with `-RootProcess <PID>` in another terminal before entering `verify`. This is a component benchmark; real websites and long sessions need separate measurement.

One local comparison on Windows 10.0.26300, WebView2 Runtime 159.0.4402.55 and 8 logical processors sampled five times at one-second intervals after eight fixture pages loaded:

| Configuration | Processes | Private working set | Total working set | Private committed |
| --- | ---: | ---: | ---: | ---: |
| Separate chrome profile, pages active | 21 | 340.26 MiB | 1151.68 MiB | 520.01 MiB |
| Shared profile, seven pages suspended | 16 | 149.75 MiB | 507.09 MiB | 411.45 MiB |

The fixture resumed and verified all eight edited drafts and JavaScript allocations in both configurations. The five samples measured 56.0% lower median private working set for this fixture, without an extension installed. It is not a measured reduction for blocker-enabled browsing, arbitrary sites or a long browsing session. Full uBlock has a separate memory cost; enabling it does not preserve that percentage claim.

A subsequent paired run of the updated fixture, with the same runtime and eight pages/seven suspended, measured these medians across five readings per phase:

| Configuration | Processes | Private working set | Total working set | Private committed |
| --- | ---: | ---: | ---: | ---: |
| Saving, no extension | 16 | 166.19 MiB | 538.43 MiB | 428.51 MiB |
| Saving, full uBlock, first readings | 17 | 315.48 MiB | 775.68 MiB | 582.80 MiB |
| Same blocker process, later readings | 17 | 259.20 MiB | 720.61 MiB | 522.79 MiB |

The first blocker readings included a 639.28 MiB private-working-set spike. The later readings were stable over that short sample, adding about 93 MiB resident private memory and one process compared with the no-extension fixture. Startup/filter-update activity is a hypothesis for the transient spike, not a traced cause. All eight drafts and allocations survived in both modes. These synthetic pages have no advertising payload, so the comparison measures extension cost without measuring any savings from blocked real-site content. It is one sequential local comparison, not a long-session or universal net-memory claim. Reports remain in ignored `artifacts/memory-*-community.json` files.

</details>

## Profiles and compatibility

Volteia uses `%LOCALAPPDATA%/Volteia` by default. When only the previous `OctaneBrowser` directory exists, startup validates its profile, requires its instance lock, and copies the data into a temporary folder. The new directory is published only after validation. The original stays available for rollback. Live control descriptors and instance locks are excluded. A profile already present at the new path takes precedence and leaves the old folder untouched. Invalid or open legacy profiles stop migration with an error.

Set `VOLTEIA_PROFILE_DIR` to keep using an explicit directory. `OCTANE_PROFILE_DIR` remains a fallback. Existing `OCTANE_MODEL_ENDPOINT`, `OCTANE_MODEL` and `OCTANE_MODEL_API_KEY` settings also remain supported, with the corresponding `VOLTEIA_*` names taking precedence. The build wrapper accepts `OCTANE_LLVM` when `VOLTEIA_LLVM` is absent. Saved `octane://newtab` addresses are recognized as `volteia://newtab`. No credentials are copied into the source or migration receipts.

## Assistant

Set these before starting the browser:

```powershell
$env:VOLTEIA_MODEL_ENDPOINT = 'https://your-provider.example/v1/chat/completions'
$env:VOLTEIA_MODEL = 'your-tool-capable-model'
# Set VOLTEIA_MODEL_API_KEY through your local environment when required.
scripts\servo.cmd run
```

The endpoint uses the OpenAI-compatible chat-completions shape, including function tools. HTTPS is required except for loopback development servers. Redirects are disabled. The browser asks before a task shares page context with the configured provider. Keys are read from the process environment and are not saved in the profile or shown in the interface.

Tasks have a 12-round / 24-tool budget, bounded responses and a stop control. Read operations return visible page text, semantic roles/names, fresh tab- and frame-scoped element references, visible same-origin frame content, and bounded option/control state; text-field values and hidden text are excluded. Navigation, opening tabs, clicking, filling, selecting and closing tabs require approval inside Volteia. Tab switching, root-page scrolling and bounded waits do not. Approval is bound to the active page and expires after 90 seconds. A denial or tool error ends the built-in task. Navigation and each new read invalidate references. Known credential, upload, payment and destructive controls are rejected; arbitrary site behavior cannot be inferred perfectly from control labels, so review every approval.

## MCP

Keep the browser open, then configure a local MCP client to launch:

```json
{
  "mcpServers": {
    "volteia": {
      "command": "D:/Projects/Volteia/target/servo/debug/volteia-browser.exe",
      "args": ["--mcp"]
    }
  }
}
```

Use the same `VOLTEIA_PROFILE_DIR` in both processes when using a custom profile. MCP uses newline-delimited JSON-RPC over stdio, supporting protocol version `2025-06-18`, initialization, ping and tools. Available tools are `browser_tabs`, `browser_read`, `browser_switch_tab`, `browser_navigate`, `browser_new_tab`, `browser_click`, `browser_fill`, `browser_select`, `browser_scroll`, `browser_wait` and `browser_close_tab`.

The stdio process forwards to the running browser over a bounded loopback-only TCP bridge using a random per-launch capability stored in the local profile. It is not a remote-control service. Protect the profile directory as you would other browser data; other processes with access to it can act as MCP clients. Websites have no privileged browser IPC handler. All tool mutations use the same in-app approval path as the built-in assistant.

## Checks and limits

Run the Servo commands above. Unit coverage includes URL validation, settings persistence, corrupt/oversized profile preservation, closed-tab recovery, pane placement, MCP framing, tool validation, and agent denial/cancellation/budgets. The native target adds actual chrome/page rendering, approval effects and expiry, snapshot exclusions, forged page IPC, lazy restoration, retained drafts, background timer throttling, split focus, address drafts and protection gate requests. `tests/fixture.mjs` provides a deterministic local model fixture; it is not evidence of hosted inference. Historical WebView2 examples are excluded from active targets with `autoexamples = false` and require porting before use.

Earlier product choices used dated public [Reddit extension](https://reddit.sentinel-team.org/posts/1txaaf0/snapshots/2026-06-05T18%3A31%3A11.874845Z) and [browser](https://reddit.sentinel-team.org/posts/1vht9im/snapshots/2026-08-07T18%3A17%3A32.03771Z) snapshots. Fresh Reddit discussion reads during the Servo migration were blocked; search snippets are leads, not verified comments or a representative survey.

The agent reads same-origin frames, but cross-origin frame contents, shadow DOM and image understanding are not implemented. Page actions are still JavaScript-mediated rather than Servo's native accessibility/action API; nested scroll containers, arbitrary keyboard input, and broad live-site coverage are not qualified. Password management, private browsing and cross-platform packaging remain outside this implementation. Windows is the exercised platform. Hosted provider inference, physical keyboard/split workflows, the native download picker/Explorer action and long-session behavior require further qualification; this is not yet a daily-driver release.
