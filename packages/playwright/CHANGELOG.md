# Changelog

## 0.8.6 — 2026-12-21

Needs plugin 0.8.6, which rejects a parameter its method does not declare.

- **Breaking:** `HasgardRpcClient.call` is typed by method name and takes only the parameters that method declares; a call with an undeclared parameter, or one of the wrong type, is refused before it is sent. `send` sends a request as given.
- A window's `call` checks its parameters like every other call; locator actions and reads had bypassed the check.
- The package's call types come from `protocol/methods.json`, the description the plugin checks requests against.

## 0.8.5 — 2026-12-14

No change to the client; released with plugin 0.8.5.

## 0.8.4 — 2026-11-25

Needs plugin 0.8.4: `waitForDownload` reads the `session` the plugin now answers with.

- `waitForDownload` resolves with a download it has not given before, whether the wait starts before or after the action, per window and with several waits at once.
- `waitForEvent` resolves with each event once; two calls waiting at once are not answered with the same event.
- `downloads.clear(window)` clears one window's downloads.
- Fix `dragTo` inside a frame: each end is sent with its own locator's frame.
- `frameLocator(...).watch()` and `.forms()`.

## 0.8.3 — 2026-11-24

- No client changes; released with plugin 0.8.3.

## 0.8.2 — 2026-11-24

- Add `hasgard.waitForDownload` and `hasgard.downloads` (`list`, `setDirectory`, `clear`). The app passes Hasgard's observer to `on_download`.
- Add `hasgard.emit`, `hasgard.events` and `hasgard.waitForEvent` for Tauri events.
- `window.nativeDialogs` works on CEF as well as Wry.
- `frameLocator(...).screenshot()` and `.diff()`; `window.screenshot(selector, { frame })`.
- `selectOption` accepts an array for a `<select multiple>`; `locator.waitFor` accepts `visible` and `hidden`.
- Needs plugin 0.8.2.

## 0.8.1 — 2026-11-24

- Add `window.nativeDialogs`: `accept({ paths, button })`, `dismiss()`, `manual()`, `list()` and `clear()` answer the dialog plugin's open, save and message dialogs in advance. Needs plugin 0.8.1; Wry only.

## 0.8.0 — 2026-11-24

- Add `window.waitForURL` and `window.waitForLoadState`; both hold across the navigation that reaches them.
- Add `window.nativeState`, `setSize`, `setPosition`, `minimize`, `maximize`, `restore` and `close` for the native window.
- Add `window.cookies`, `setCookie` and `clearCookies` for the webview's cookie store, `HttpOnly` cookies included.
- Add `hasgard.clipboardText` and `setClipboardText` for the system clipboard.
- `setInputFiles` sends a file too large for one request by path, for the application to read; small files travel inline as before.
- `HasgardProcess.diagnostics()` reports the application's pid and exit on Windows.
- These need plugin 0.8.0.

## 0.7.3 — 2026-11-23

- Add `toBeHidden`, `toBeEnabled`, `toBeDisabled`, `toBeChecked`, `toContainText`, `toHaveValue`, `toHaveAttribute` and `toHaveCount`.
- `getByRole` matches in the page through the `role` query dimension instead of taking a full snapshot per action. Refs held elsewhere and the `diff` baseline are no longer reset by a role locator.
- Assertions and indexed or filtered `waitFor` re-read after 10, 20, then 50 ms instead of a fixed 50 ms.
- A pending `watch` no longer blocks actions awaited after it; requires plugin 0.7.3.
- On Windows, `screenshot` returns composited pixels with plugin 0.7.3.

## 0.6.8 — 2026-11-15

- Align package versions with the plugin's CEF ipc and screenshot release. The client API is unchanged from 0.6.7.

## 0.6.7 — 2026-11-13

- Align package versions with the plugin's `TAURI_HASGARD_PRESS=window` release. The client API is unchanged from 0.6.6; type-check against `@playwright/test` 1.65.0.

## 0.6.6 — 2026-11-09

- Align package versions with the completed CEF backend release. The client API is unchanged from 0.6.5.

## 0.6.5 — 2026-11-09

- Add optional `WindowInfo.windowLabel` to distinguish a CEF child webview from its native host. Existing clients and Wry applications keep the same protocol.
- Document viewport versus whole-window native screenshots.

## 0.6.4 — 2026-11-02

- Add `window.heapSnapshot(outputPath)`: writes the webview's JavaScript heap snapshot and returns `{ outputPath, byteSize, format }` (`"jsc"` on macOS, `"v8"` on Windows).

## 0.6.3 — 2026-11-01

- Send the target window label in native screenshot requests.
- Complete the cross-platform setup tutorial and document worker state and lifecycle behavior.

## 0.6.0-alpha.5 — 2026-10-26

- Require Node 24 or later.
- Stop shipping `*.test.d.ts` declaration files.
- Attach the cleanup failure as `cause` when a launch fails and process cleanup also fails.

## 0.6.0-alpha.4 — 2026-10-26

- Supersede the unpublished alpha.3 release attempt.
- Keep process exit diagnostics coverage independent of runtime crash handlers.

## 0.6.0-alpha.3 — 2026-10-26

- Build the package and process supervisor with Bun, retaining TypeScript declaration output.
- Update Playwright to 1.64.1, TypeScript to 7.0.2, and Vitest to 5.0.5.
- Apply modern JavaScript conventions and Bun/ts7-lint checks throughout the client and tests.

## 0.4.1 — 2026-09-07

- Keep waiting for process-group disappearance when a zero-signal probe returns
  EPERM during macOS teardown; preserve errors from actual termination signals.
- Supersedes the blocked 0.4.0 release attempt and includes its changes below.

## 0.4.0 — 2026-09-07

- Known limitation: native keyboard rechecks still include unresolved failures.
  The review records implementation consensus, not a fully passing native suite.
  See `benchmarks/macos/REVIEW.md` in the repository for the verification record.

- Terminate owned process groups even when endpoint metadata becomes
  inaccessible during startup; retain and retry endpoint cleanup errors.

- **Breaking:** `window.press` defaults to trusted WebView-keyup completion.
  `{ completion: "native" }` confirms OS posting only for native shortcuts or
  navigation. `{ waitFor, timeoutMs }` adds an application postcondition held
  under the plugin's cross-connection keyboard lock, capped at ten seconds.
- Preserve crashes and log tails in `HasgardProcess.diagnostics()` and fixture
  failure attachments. A failed screenshot no longer masks the test error.
- Remove owned stale endpoints after normal teardown and worker death while
  preserving replacement files and live foreign sockets.
- Reject RPC errors in both positive and negated assertions; read once even
  when their timeout is zero.

- Watch JavaScript and declarations separately in development, avoiding tsup
  declaration generation that is incompatible with the installed TypeScript API.

- Reap managed macOS applications after a Playwright worker is SIGKILLed using an
  independent IPC supervisor. Share normal and orphan group cleanup, bound IPC
  output buffering, and verify both real native teardown and resistant children.
- Make fixture turn heights actually unequal and assert their rendered dimensions.

- Fix Unix process-group cleanup, restart after launch failures, concurrent stop,
  live socket preservation, connection-based readiness, and bounded diagnostics.
- Validate JSON-RPC envelopes against shared contract cases. Preserve explicit
  null results, reject missing results, and report uncorrelated server errors.
- Reject requests above the plugin's 1 MiB UTF-8 line limit before sending them.

## 0.3.0

- Add `locator.click(options)` with `modifiers`, `button`, `clickCount`, and
  `position`. A right press raises `contextmenu` and a middle press raises
  `auxclick`; neither raises `click`, matching the platform. `dblclick` is now
  `click({ clickCount: 2 })`, so `detail` escalates across the presses and one
  `dblclick` closes the gesture.
- Add `window.frameLocator(selector)`, chainable for nested frames. Same-origin
  only: injected script is bound by the same-origin policy exactly as page
  script is, and a cross-origin frame reports that rather than looking empty.
- Add `window.routes.{fulfill, abort, list, clear}` to shape what the page's own
  `fetch` and `XMLHttpRequest` receive. Rules are declarative rather than
  per-request callbacks, since the bridge cannot await a handler while the page
  sits inside `fetch`. Tauri's own IPC is never routed; without that exclusion a
  `**` rule would swallow the bridge's replies and brick the session.
- Fix the CLI aborting with `STATUS_STACK_OVERFLOW` on Windows, where the 1 MiB
  main-thread stack could not build the clap command tree. Every invocation
  crashed there, including the Scoop binaries.

## 0.2.1

Supersedes `0.2.0`, which was tagged but never published.

- Add `locator.filter({ hasText, hasNotText })`. Filters compose and apply before
  `nth`, so `filter(...).first()` is the first _matching_ element.
- Add `locator.setInputFiles(...)`, accepting paths on the test machine or
  in-memory payloads. An empty array deselects.
- Add `locator.wheel(dx, dy)` and `window.wheel(dx, dy)`. The page sees a real
  `wheel` event and may cancel it; the promise resolves to whether it did.
- Add `locator.clear()`.
- Add `window.dialogs.{accept, dismiss, list, clear}`. `alert`/`confirm`/`prompt`
  block the webview until answered, so they are now always answered — dismissed
  by default — and recorded. Without this, an app that calls `confirm()` froze
  and every in-flight call failed on an unrelated timeout.
- Fix `count()` and `waitFor()` ignoring filters on a CSS locator, which reported
  the unfiltered count and woke on an excluded match.

## 0.1.2

- Keep Windows native E2E diagnostics without allowing Windows-only failures to block releases.

## 0.1.1

- Keep Windows builds, E2E coverage, release archives, and Scoop distribution enabled.
- Skip the unsupported WebView2 Tab-traversal assertion without weakening the remaining Windows E2E suite.

## 0.1.0

- Introduce the protocol-native `HasgardApplication`, `HasgardWindow`, and `HasgardLocator` APIs.
- Add Playwright Test worker fixtures with explicit socket and Tauri window isolation.
- Add CSS, accessibility role/name, snapshot-ref, and coordinate targets.
- Add per-window serialization for atomic `snapshot → match → action` operations.
- Add strict JSON-RPC 2.0 framing, response-ID matching, and typed RPC errors.
- Add native failure screenshots and a real multi-window Tauri E2E fixture.
- Remove the copied fake `Page`, browser mock mode, CDP fallback, and whitespace-split process launcher.
