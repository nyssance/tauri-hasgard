/* eslint-disable @typescript-eslint/require-await -- RPC mocks must return promises, and the stubbed replies are synchronous */
import { expect, test, vi } from "vitest"

import { HasgardRpcClient, HasgardRpcError } from "./rpc-client.js"
import { HasgardApplication, HasgardWindow } from "./window.js"

test("waitForWindow does not return an about:blank or loading webview", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send")
  let stateCall = 0
  call.mockImplementation(async (method) => {
    if (method === "windows.list") {
      return {
        windows: [
          {
            label: "settings",
            url: "tauri://localhost/settings.html",
            title: "Settings"
          }
        ]
      }
    }
    if (method === "state") {
      stateCall += 1
      return {
        url: stateCall === 1 ? "about:blank" : "tauri://localhost/settings.html",
        title: "Settings",
        readyState: stateCall < 3 ? "loading" : "complete",
        viewport: { width: 800, height: 600 },
        scroll: { x: 0, y: 0 },
        plugin_version: "0.1.0"
      }
    }
    throw new Error(`Unexpected method: ${method}`)
  })

  const window = await new HasgardApplication(rpc).waitForWindow("settings", 1_000)

  expect(window.label).toBe("settings")
  expect(stateCall).toBe(3)
})

test("waitForWindowReady polls the current document instead of installing one long wait", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send")
  let countCall = 0
  call.mockImplementation(async (method) => {
    if (method === "windows.list") {
      return {
        windows: [
          {
            label: "settings",
            url: "tauri://localhost/settings.html",
            title: "Settings"
          }
        ]
      }
    }
    if (method === "state") {
      return {
        url: "tauri://localhost/settings.html",
        title: "Settings",
        readyState: "complete",
        viewport: { width: 800, height: 600 },
        scroll: { x: 0, y: 0 },
        plugin_version: "0.1.0"
      }
    }
    if (method === "count") {
      countCall += 1
      return { count: countCall === 1 ? 0 : 1 }
    }
    throw new Error(`Unexpected method: ${method}`)
  })

  const window = await new HasgardApplication(rpc).waitForWindowReady(
    "settings",
    'html[data-hasgard-ready="true"]',
    1_000
  )

  expect(window.label).toBe("settings")
  expect(countCall).toBe(2)
  expect(call).not.toHaveBeenCalledWith("wait", expect.anything())
})

test("window readiness retries only the explicit handshake-pending error", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const pending = new HasgardRpcError(-32002, "handshake pending", undefined)
  const denied = new HasgardRpcError(-32603, "access denied", undefined)
  let attempts = 0
  let failure: Error = pending
  vi.spyOn(rpc, "send").mockImplementation(async (method) => {
    if (method === "windows.list") return { windows: [{ label: "main", url: "tauri://localhost/", title: "App" }] }
    if (method === "state") {
      attempts++
      if (attempts === 1) throw failure
      return {
        url: "tauri://localhost/",
        title: "App",
        readyState: "complete",
        viewport: { width: 1, height: 1 },
        scroll: { x: 0, y: 0 },
        plugin_version: "test"
      }
    }
    throw new Error(`Unexpected method: ${method}`)
  })
  const app = new HasgardApplication(rpc)
  expect((await app.waitForWindow("main", 500)).label).toBe("main")
  expect(attempts).toBe(2)
  attempts = 0
  failure = denied
  await expect(app.waitForWindow("main", 500)).rejects.toBe(denied)
  expect(attempts).toBe(1)
})

test("role locator matches in the page and sends the resolved ref to the requested window", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send")
  call.mockImplementation(async (method) => {
    if (method === "query") {
      return { elements: [{ ref: "e2", role: "button", depth: 1, name: "Save" }] }
    }
    if (method === "click") return { ok: true }
    throw new Error(`Unexpected method: ${method}`)
  })

  const window = new HasgardWindow(rpc, "settings")
  await window.getByRole("button", { name: "Save", exact: true }).click()

  expect(call).toHaveBeenNthCalledWith(1, "query", {
    by: "role",
    value: "button",
    name: "Save",
    exact: true,
    window: "settings"
  })
  expect(call).toHaveBeenNthCalledWith(2, "click", {
    ref: "e2",
    window: "settings"
  })
  expect(call).not.toHaveBeenCalledWith("snapshot", expect.anything())
})

test("role locator sends a regular expression name as its source and flags", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send").mockResolvedValue({ elements: [] })

  await new HasgardWindow(rpc, "main").getByRole("button", { name: /^save$/i }).count()

  expect(call).toHaveBeenCalledWith("query", {
    by: "role",
    value: "button",
    name: { source: "^save$", flags: "i" },
    window: "main"
  })
})

test("role locator rejects ambiguous matches instead of choosing one", async () => {
  const rpc = new HasgardRpcClient("/unused")
  vi.spyOn(rpc, "send").mockResolvedValue({
    elements: [
      { ref: "e1", role: "button", depth: 1, name: "Save draft" },
      { ref: "e2", role: "button", depth: 1, name: "Save copy" }
    ]
  })

  const locator = new HasgardWindow(rpc, "main").getByRole("button", {
    name: "Save"
  })
  await expect(locator.click()).rejects.toThrow("resolved to 2 elements; expected exactly one")
})

test("selector count validates the bridge object shape", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send").mockResolvedValue({ count: 80 })
  const window = new HasgardWindow(rpc, "main")

  await expect(window.locator("[data-turn]").count()).resolves.toBe(80)
  expect(call).toHaveBeenCalledWith("count", {
    selector: "[data-turn]",
    window: "main"
  })
})

test("storage.get reports a missing key as null instead of an empty string", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send").mockResolvedValue({ found: false })
  const window = new HasgardWindow(rpc, "main")

  await expect(window.storage.get("token")).resolves.toBeNull()
  expect(call).toHaveBeenCalledWith("storage.get", {
    key: "token",
    window: "main"
  })
})

test("storage routes sessionStorage through the session flag", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send").mockResolvedValue({ found: true, value: "abc" })
  const window = new HasgardWindow(rpc, "main")

  await expect(window.storage.get("token", { session: true })).resolves.toBe("abc")
  expect(call).toHaveBeenCalledWith("storage.get", {
    key: "token",
    session: true,
    window: "main"
  })
})

test("getAttribute distinguishes an absent attribute from an empty one", async () => {
  const rpc = new HasgardRpcClient("/unused")
  vi.spyOn(rpc, "send").mockResolvedValue({ disabled: "", id: "save" })
  const locator = new HasgardWindow(rpc, "main").locator("#save")

  await expect(locator.getAttribute("disabled")).resolves.toBe("")
  await expect(locator.getAttribute("hidden")).resolves.toBeNull()
})

test("dragTo resolves source and destination inside one window lock", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const methods: string[] = []
  const call = vi.spyOn(rpc, "send")
  call.mockImplementation(async (method, params) => {
    methods.push(method)
    if (method === "query") {
      const { value } = params as { value: string }
      return {
        elements:
          value === "listitem"
            ? [{ ref: "e1", role: "listitem", depth: 1, name: "Card" }]
            : [{ ref: "e2", role: "list", depth: 1, name: "Done" }]
      }
    }
    if (method === "drag") return { ok: true }
    throw new Error(`Unexpected method: ${method}`)
  })
  const window = new HasgardWindow(rpc, "main")

  await window
    .getByRole("listitem", { name: "Card", exact: true })
    .dragTo(window.getByRole("list", { name: "Done", exact: true }))

  expect(methods).toEqual(["query", "query", "drag"])
  expect(call).toHaveBeenLastCalledWith("drag", {
    source: { ref: "e1" },
    target: { ref: "e2" },
    window: "main"
  })
})

test("dragTo sends each end in its own frame", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send").mockResolvedValue({ ok: true })
  const window = new HasgardWindow(rpc, "main")

  // A selector locator resolves in the bridge, so the call carries the frame or acts on the page.
  await window.frameLocator("#pane").locator("#card").dragTo(window.locator("#bin"))

  expect(call).toHaveBeenLastCalledWith("drag", {
    source: { selector: "#card", frame: ["#pane"] },
    target: { selector: "#bin" },
    window: "main"
  })
})

test("dragTo refuses locators from two different windows", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const source = new HasgardWindow(rpc, "main").locator("#card")
  const destination = new HasgardWindow(rpc, "settings").locator("#column")

  await expect(source.dragTo(destination)).rejects.toThrow("same window")
})

test("diff parses added, removed, and changed elements", async () => {
  const rpc = new HasgardRpcClient("/unused")
  vi.spyOn(rpc, "send").mockResolvedValue({
    added: [{ ref: "e3", role: "alert", depth: 2, name: "Saved" }],
    removed: [],
    changed: [
      {
        old: { ref: "e1", role: "button", depth: 1, name: "Save", disabled: true },
        new: { ref: "e1", role: "button", depth: 1, name: "Save", disabled: false },
        changes: ["disabled"]
      }
    ]
  })

  const diff = await new HasgardWindow(rpc, "main").diff()

  expect(diff.added[0]?.name).toBe("Saved")
  expect(diff.removed).toEqual([])
  expect(diff.changed[0]?.changes).toEqual(["disabled"])
  expect(diff.changed[0]?.old.disabled).toBe(true)
  expect(diff.changed[0]?.new.disabled).toBe(false)
})

test("consoleLogs rejects a malformed bridge entry instead of yielding a partial one", async () => {
  const rpc = new HasgardRpcClient("/unused")
  vi.spyOn(rpc, "send").mockResolvedValue([{ id: 1, timestamp: 2, level: "warn", args: [], source: null }, { id: 2 }])

  await expect(new HasgardWindow(rpc, "main").consoleLogs()).rejects.toThrow(
    "console.getLogs[1].timestamp must be a number"
  )
})

test("watch maps millisecond options onto the bridge parameter names", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send").mockResolvedValue({
    added: [{ tag: "li", text: "New row" }],
    removed: [],
    modified: [],
    truncated: false
  })

  const changes = await new HasgardWindow(rpc, "main").watch({
    selector: "#list",
    timeoutMs: 4_000,
    stableMs: 200
  })

  expect(changes.added[0]?.tag).toBe("li")
  expect(call).toHaveBeenCalledWith("watch", {
    selector: "#list",
    timeout: 4_000,
    stable: 200,
    window: "main"
  })
})

test("screenshotNative captures the webview itself when no window id is given", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send").mockResolvedValue({
    output_path: "/tmp/shot.png",
    window_id: 43,
    width: 1600,
    height: 1200,
    scale_factor: 2,
    byte_size: 1024,
    backend: "wkwebview",
    tcc_denied: false
  })

  const shot = await new HasgardWindow(rpc, "settings").screenshotNative({ outputPath: "/tmp/shot.png" })

  expect(shot.backend).toBe("wkwebview")
  // No window listing round-trip: the plugin resolves the routed label and
  // renders through WebKit using the window label and output path.
  expect(call).toHaveBeenCalledTimes(1)
  expect(call).toHaveBeenLastCalledWith("screenshot_native", { window: "settings", output_path: "/tmp/shot.png" })
})

test("heapSnapshot routes to the window and validates the format", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send").mockResolvedValue({ output_path: "/tmp/heap.json", byte_size: 42, format: "jsc" })

  await expect(new HasgardWindow(rpc, "settings").heapSnapshot("/tmp/heap.json")).resolves.toEqual({
    outputPath: "/tmp/heap.json",
    byteSize: 42,
    format: "jsc"
  })
  expect(call).toHaveBeenLastCalledWith("heap.snapshot", { window: "settings", output_path: "/tmp/heap.json" })

  call.mockResolvedValue({ output_path: "/tmp/heap.json", byte_size: 42, format: "hprof" })
  await expect(new HasgardWindow(rpc, "main").heapSnapshot("/tmp/heap.json")).rejects.toThrow("unexpected hprof")
})

test("an explicit windowId skips the lookup entirely", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send").mockResolvedValue({
    output_path: "/tmp/x.png",
    window_id: 7,
    width: 1,
    height: 1,
    scale_factor: 1,
    byte_size: 1,
    backend: "screencapture",
    tcc_denied: false
  })

  await new HasgardWindow(rpc, "main").screenshotNative({ outputPath: "/tmp/x.png", windowId: 7 })

  expect(call).toHaveBeenCalledTimes(1)
  expect(call).not.toHaveBeenCalledWith("windows.list", expect.anything())
})

test("recorder.stop returns the recorded actions with their extra params", async () => {
  const rpc = new HasgardRpcClient("/unused")
  vi.spyOn(rpc, "send").mockResolvedValue({
    entries: [{ action: "click", timestamp: 120, ref: "e3" }],
    count: 1
  })

  const result = await new HasgardApplication(rpc).recorder.stop()

  expect(result.count).toBe(1)
  expect(result.entries[0]).toEqual({ action: "click", timestamp: 120, ref: "e3" })
})

test("getByText resolves through the query op, not through a snapshot name", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send")
  call.mockImplementation(async (method) => {
    if (method === "query") {
      return { elements: [{ ref: "e9", role: "button", depth: 2, name: "Save" }] }
    }
    if (method === "click") return { ok: true }
    throw new Error(`Unexpected method: ${method}`)
  })

  await new HasgardWindow(rpc, "main").getByText("Submit").click()

  expect(call).toHaveBeenNthCalledWith(1, "query", { by: "text", value: "Submit", window: "main" })
  expect(call).toHaveBeenNthCalledWith(2, "click", { ref: "e9", window: "main" })
  expect(call).not.toHaveBeenCalledWith("snapshot", expect.anything())
})

test("each getBy helper selects its own dimension", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send").mockResolvedValue({ elements: [] })
  const window = new HasgardWindow(rpc, "main")

  await window.getByLabel("Email").count()
  await window.getByPlaceholder("Search").count()
  await window.getByAltText("Logo").count()
  await window.getByTitle("Close").count()
  await window.getByTestId("save").count()

  expect(call.mock.calls.map(([, params]) => (params as Record<string, unknown>).by)).toEqual([
    "label",
    "placeholder",
    "alt",
    "title",
    "testid"
  ])
})

test("exact is forwarded only when set, and getByTestId never sends it", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send").mockResolvedValue({ elements: [] })
  const window = new HasgardWindow(rpc, "main")

  await window.getByText("Save", { exact: true }).count()
  await window.getByText("Save").count()
  await window.getByTestId("save").count()

  expect(call).toHaveBeenNthCalledWith(1, "query", { by: "text", value: "Save", exact: true, window: "main" })
  expect(call).toHaveBeenNthCalledWith(2, "query", { by: "text", value: "Save", window: "main" })
  expect(call).toHaveBeenNthCalledWith(3, "query", { by: "testid", value: "save", window: "main" })
})

test("an ambiguous text locator refuses to pick one, and nth narrows it", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send")
  call.mockImplementation(async (method) => {
    if (method === "query") {
      return {
        elements: [
          { ref: "e1", role: "listitem", depth: 1, name: "Row" },
          { ref: "e2", role: "listitem", depth: 1, name: "Row" }
        ]
      }
    }
    if (method === "click") return { ok: true }
    throw new Error(`Unexpected method: ${method}`)
  })
  const window = new HasgardWindow(rpc, "main")

  await expect(window.getByText("Row").click()).rejects.toThrow("resolved to 2 elements")

  await window.getByText("Row").last().click()
  expect(call).toHaveBeenLastCalledWith("click", { ref: "e2", window: "main" })
})

test("waitForFunction returns the predicate's own value and forwards the poll interval", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send").mockResolvedValue({ found: true, value: 42 })

  const value = await new HasgardWindow(rpc, "main").waitForFunction<number>("window.rows.length", {
    timeoutMs: 3_000,
    pollMs: 25
  })

  expect(value).toBe(42)
  expect(call).toHaveBeenCalledWith("wait", {
    expression: "window.rows.length",
    timeout: 3_000,
    poll: 25,
    window: "main"
  })
})

test("nativeDialogs sets the policy for native dialogs and lists what was answered", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send")
  const window = new HasgardWindow(rpc, "main")

  call.mockResolvedValueOnce({ action: "accept", paths: ["/tmp/a.csv"], button: null })
  expect(await window.nativeDialogs.accept({ paths: ["/tmp/a.csv"] })).toEqual({
    action: "accept",
    paths: ["/tmp/a.csv"],
    button: null
  })
  call.mockResolvedValueOnce({ action: "accept", paths: [], button: "Discard" })
  await window.nativeDialogs.accept({ button: "Discard" })
  call.mockResolvedValueOnce({ action: "dismiss", paths: [], button: null })
  await window.nativeDialogs.dismiss()
  call.mockResolvedValueOnce({ action: "manual", paths: [], button: null })
  await window.nativeDialogs.manual()
  const record = { id: 1, timestamp: 5, kind: "save", accepted: true, title: "Export", result: "/tmp/a.csv" }
  call.mockResolvedValueOnce({ dialogs: [record], policy: { action: "manual", paths: [], button: null } })
  expect((await window.nativeDialogs.list()).dialogs).toEqual([record])

  expect(call).toHaveBeenNthCalledWith(1, "nativeDialog.handle", {
    action: "accept",
    paths: ["/tmp/a.csv"],
    window: "main"
  })
  expect(call).toHaveBeenNthCalledWith(2, "nativeDialog.handle", {
    action: "accept",
    button: "Discard",
    window: "main"
  })
  expect(call).toHaveBeenNthCalledWith(3, "nativeDialog.handle", { action: "dismiss", window: "main" })
  expect(call).toHaveBeenNthCalledWith(4, "nativeDialog.handle", { action: "manual", window: "main" })
  expect(call).toHaveBeenNthCalledWith(5, "nativeDialog.list", { window: "main" })

  call.mockResolvedValueOnce({ action: "always", paths: [], button: null })
  await expect(window.nativeDialogs.dismiss()).rejects.toThrow(/policy\.action/)
})

test("events are emitted to the application and read back from what it emitted", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send")
  const application = new HasgardApplication(rpc)
  const recorded = { id: 3, timestamp: 9, event: "saved", payload: { id: 7 } }

  call.mockResolvedValueOnce({ emitted: "ping" })
  await application.emit("ping", { n: 1 }, { window: "settings" })
  call.mockResolvedValueOnce({ emitted: "ping" })
  await application.emit("ping")
  // waitForEvent: listen, an empty read, then the event.
  call.mockResolvedValueOnce({ listening: ["saved"] })
  call.mockResolvedValueOnce({ events: [], listening: ["saved"] })
  call.mockResolvedValueOnce({ events: [recorded], listening: ["saved"] })
  expect(await application.waitForEvent("saved", { timeoutMs: 2_000, sinceId: 2 })).toEqual(recorded)

  expect(call).toHaveBeenNthCalledWith(1, "event.emit", { event: "ping", payload: { n: 1 }, window: "settings" })
  expect(call).toHaveBeenNthCalledWith(2, "event.emit", { event: "ping", payload: null })
  expect(call).toHaveBeenNthCalledWith(3, "event.listen", { event: "saved" })
  expect(call).toHaveBeenNthCalledWith(4, "event.list", { event: "saved", sinceId: 2 })

  call.mockResolvedValue({ events: [], listening: [] })
  await expect(application.waitForEvent("never", { timeoutMs: 30 })).rejects.toThrow(/did not emit "never"/)
})

test("downloads are waited for and listed as the application reported them", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send")
  const application = new HasgardApplication(rpc)
  const download = {
    id: 4,
    timestamp: 9,
    window: "main",
    url: "blob:x",
    path: "/tmp/a.txt",
    state: "finished"
  }

  call.mockResolvedValueOnce({ ...download, session: 77 })
  expect(await application.waitForDownload({ timeoutMs: 3_000, sinceId: 3, window: "main" })).toEqual(download)
  call.mockResolvedValueOnce({ downloads: [download], directory: null, session: 77 })
  expect(await application.downloads.list()).toEqual([download])
  call.mockResolvedValueOnce({ directory: "/tmp/out" })
  await application.downloads.setDirectory("/tmp/out")

  expect(call).toHaveBeenNthCalledWith(1, "downloads.wait", { timeout: 3_000, sinceId: 3, window: "main" })
  expect(call).toHaveBeenNthCalledWith(2, "downloads.list", {})
  expect(call).toHaveBeenNthCalledWith(3, "downloads.setDirectory", { path: "/tmp/out" })

  call.mockResolvedValueOnce({ ...download, state: "paused" })
  await expect(application.waitForDownload({ sinceId: 0 })).rejects.toThrow(/download\.state/)
})

test("each finished download answers one waitForDownload, in one run of the application", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send")
  const application = new HasgardApplication(rpc)
  const file = (id: number, window = "main") => ({
    id,
    timestamp: 1,
    window,
    url: "blob:x",
    path: `/tmp/${id}`,
    state: "finished"
  })
  const answers = (session: number, ...downloads: object[]) => {
    for (const download of downloads) {
      call.mockResolvedValueOnce({ downloads: [], directory: null, session })
      call.mockResolvedValueOnce({ ...download, session })
    }
  }
  const waited = () =>
    call.mock.calls
      .filter(([method]) => method === "downloads.wait")
      .map(([, params]) => {
        const { timeout: _timeout, ...rest } = params as Record<string, unknown>
        return rest
      })

  // The second file of window "side" ended before "main"'s; a filtered wait must not hide it.
  answers(77, file(2, "main"))
  expect((await application.waitForDownload({ window: "main" })).id).toBe(2)
  answers(77, file(1, "side"))
  expect((await application.waitForDownload({ window: "side" })).id).toBe(1)
  // Answered with one this client was already given, by a call waiting alongside: it asks again.
  answers(77, file(1, "side"), file(3))
  expect((await application.waitForDownload()).id).toBe(3)
  // The application was restarted: its ids are counted from one again.
  answers(99, file(1))
  expect((await application.waitForDownload()).id).toBe(1)

  expect(waited()).toEqual([
    { window: "main", session: 77, except: [] },
    { window: "side", session: 77, except: [2] },
    { session: 77, except: [2, 1] },
    { session: 77, except: [2, 1] },
    { session: 99, except: [] }
  ])
})

test("each event answers one waitForEvent", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send")
  const application = new HasgardApplication(rpc)
  const first = { id: 4, timestamp: 1, event: "saved", payload: null }
  const second = { id: 6, timestamp: 2, event: "saved", payload: null }

  call.mockResolvedValueOnce({ listening: ["saved"] })
  call.mockResolvedValueOnce({ events: [first], listening: ["saved"] })
  expect(await application.waitForEvent("saved")).toEqual(first)
  // The second wait starts after the event the first one returned, so the old one cannot satisfy it.
  call.mockResolvedValueOnce({ listening: ["saved"] })
  call.mockResolvedValueOnce({ events: [second], listening: ["saved"] })
  expect(await application.waitForEvent("saved")).toEqual(second)

  expect(call).toHaveBeenNthCalledWith(2, "event.list", { event: "saved", sinceId: 0 })
  expect(call).toHaveBeenNthCalledWith(4, "event.list", { event: "saved", sinceId: 4 })
})

test("two waitForEvent calls at once are answered with different events", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const recorded = [
    { id: 1, timestamp: 1, event: "saved", payload: "first" },
    { id: 2, timestamp: 2, event: "saved", payload: "second" }
  ]
  vi.spyOn(rpc, "send").mockImplementation(async (method, params) => {
    if (method === "event.listen") return { listening: ["saved"] }
    const { sinceId } = params as { sinceId: number }
    return { events: recorded.filter((event) => event.id > sinceId), listening: ["saved"] }
  })
  const application = new HasgardApplication(rpc)

  const both = await Promise.all([application.waitForEvent("saved"), application.waitForEvent("saved")])

  expect(both.map((event) => event.payload).toSorted()).toEqual(["first", "second"])
})

test("clipboard methods read and write the system clipboard's text", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send")
  const application = new HasgardApplication(rpc)

  call.mockResolvedValueOnce({ written: true })
  await application.setClipboardText("copied")
  call.mockResolvedValueOnce({ text: "copied" })
  expect(await application.clipboardText()).toBe("copied")
  call.mockResolvedValueOnce({ text: null })
  expect(await application.clipboardText()).toBeNull()

  expect(call).toHaveBeenNthCalledWith(1, "clipboard.write", { text: "copied" })
  expect(call).toHaveBeenNthCalledWith(2, "clipboard.read")
})

test("cookie methods use the cookie store and parse what it holds", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const stored = {
    name: "sid",
    value: "abc",
    domain: "example.test",
    path: "/",
    expires: null,
    httpOnly: true,
    secure: true,
    sameSite: "Lax"
  }
  const call = vi.spyOn(rpc, "send")
  const window = new HasgardWindow(rpc, "main")

  call.mockResolvedValueOnce(stored)
  expect(await window.setCookie({ name: "sid", value: "abc", url: "https://example.test/", httpOnly: true })).toEqual(
    stored
  )
  call.mockResolvedValueOnce([stored])
  expect(await window.cookies({ url: "https://example.test/" })).toEqual([stored])
  call.mockResolvedValueOnce({ removed: 1 })
  expect(await window.clearCookies({ name: "sid" })).toBe(1)

  expect(call).toHaveBeenNthCalledWith(1, "cookies.set", {
    name: "sid",
    value: "abc",
    url: "https://example.test/",
    httpOnly: true,
    window: "main"
  })
  expect(call).toHaveBeenNthCalledWith(2, "cookies.get", { url: "https://example.test/", window: "main" })
  expect(call).toHaveBeenNthCalledWith(3, "cookies.clear", { name: "sid", window: "main" })

  call.mockResolvedValueOnce([{ ...stored, sameSite: "lax" }])
  await expect(window.cookies()).rejects.toThrow(/sameSite/)
})

test("native window methods call window.* and parse the reported state", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const state = {
    label: "main",
    x: 10,
    y: 20,
    width: 800,
    height: 600,
    scaleFactor: 2,
    visible: true,
    focused: false,
    minimized: false,
    maximized: false,
    fullscreen: false
  }
  const call = vi.spyOn(rpc, "send").mockResolvedValue(state)
  const window = new HasgardWindow(rpc, "main")

  expect(await window.nativeState()).toEqual(state)
  expect(await window.setSize(800, 600)).toEqual(state)
  await window.setPosition(10, 20)
  await window.maximize()
  await window.restore()

  expect(call).toHaveBeenNthCalledWith(1, "window.state", { window: "main" })
  expect(call).toHaveBeenNthCalledWith(2, "window.resize", { width: 800, height: 600, window: "main" })
  expect(call).toHaveBeenNthCalledWith(3, "window.move", { x: 10, y: 20, window: "main" })
  expect(call).toHaveBeenNthCalledWith(4, "window.maximize", { window: "main" })
  expect(call).toHaveBeenNthCalledWith(5, "window.restore", { window: "main" })

  call.mockResolvedValue({ ...state, width: "800" })
  await expect(window.nativeState()).rejects.toThrow(/window\.width/)
})

test("waitFor visible and hidden follow what a user sees, not only the document", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const answers: Record<string, unknown[]> = {
    count: [{ count: 0 }, { count: 1 }, { count: 1 }, { count: 1 }, { count: 0 }],
    visible: [{ visible: false }, { visible: true }, { visible: true }]
  }
  vi.spyOn(rpc, "send").mockImplementation(async (method) => {
    const next = answers[method]?.shift()
    if (next === undefined) throw new Error(`Unexpected ${method}`)
    return next
  })
  const locator = new HasgardWindow(rpc, "main").locator("#toast")

  // Absent, then attached but hidden, then shown.
  await locator.waitFor({ state: "visible", timeoutMs: 2_000 })
  // Still shown once, then removed from the document: that is hidden too.
  await locator.waitFor({ state: "hidden", timeoutMs: 2_000 })
  expect(answers.count).toEqual([])
  expect(answers.visible).toEqual([])
})

test("waitForURL sends a glob as is and a RegExp as its source and flags", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send").mockResolvedValue({ found: true, url: "app://x/home", readyState: "complete" })
  const window = new HasgardWindow(rpc, "main")

  await window.waitForURL("**/home", { waitUntil: "load", timeoutMs: 2_000 })
  await window.waitForURL(/\/HOME$/i)
  await window.waitForLoadState()
  await window.waitForLoadState("domcontentloaded", { timeoutMs: 500 })

  expect(call).toHaveBeenNthCalledWith(1, "wait", { url: "**/home", load: "load", timeout: 2_000, window: "main" })
  expect(call).toHaveBeenNthCalledWith(2, "wait", { url: { source: "\\/HOME$", flags: "i" }, window: "main" })
  expect(call).toHaveBeenNthCalledWith(3, "wait", { load: "load", window: "main" })
  expect(call).toHaveBeenNthCalledWith(4, "wait", { load: "domcontentloaded", timeout: 500, window: "main" })
})

test("waitForFunction omits timing options so the bridge keeps its own defaults", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send").mockResolvedValue({ found: true, value: true })

  await new HasgardWindow(rpc, "main").waitForFunction("ready")

  expect(call).toHaveBeenCalledWith("wait", { expression: "ready", window: "main" })
})

test("check and uncheck drive an explicit state rather than toggling", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send").mockResolvedValue({ ok: true })
  const locator = new HasgardWindow(rpc, "main").locator("#agree")

  await locator.check()
  await locator.uncheck()
  await locator.toggle()

  expect(call).toHaveBeenNthCalledWith(1, "check", { selector: "#agree", checked: true, window: "main" })
  expect(call).toHaveBeenNthCalledWith(2, "check", { selector: "#agree", checked: false, window: "main" })
  expect(call).toHaveBeenNthCalledWith(3, "check", { selector: "#agree", window: "main" })
})

test("nth sends the ordinal with the selector so resolution and action share a round trip", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send").mockResolvedValue({ ok: true })
  const window = new HasgardWindow(rpc, "main")

  await window.locator(".row").nth(2).click()
  await window.locator(".row").last().click()

  expect(call).toHaveBeenNthCalledWith(1, "click", { selector: ".row", index: 2, window: "main" })
  expect(call).toHaveBeenNthCalledWith(2, "click", { selector: ".row", index: -1, window: "main" })
})

test("nth on a role locator picks from the matches instead of erroring on ambiguity", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send")
  call.mockImplementation(async (method) => {
    if (method === "query") {
      return {
        elements: [
          { ref: "e1", role: "listitem", depth: 1, name: "Row" },
          { ref: "e2", role: "listitem", depth: 1, name: "Row" },
          { ref: "e3", role: "listitem", depth: 1, name: "Row" }
        ]
      }
    }
    if (method === "click") return { ok: true }
    throw new Error(`Unexpected method: ${method}`)
  })
  const window = new HasgardWindow(rpc, "main")

  await window.getByRole("listitem", { name: "Row", exact: true }).last().click()

  expect(call).toHaveBeenLastCalledWith("click", { ref: "e3", window: "main" })
})

test("nth rejects a fractional index at the call site", () => {
  const rpc = new HasgardRpcClient("/unused")
  expect(() => new HasgardWindow(rpc, "main").locator(".row").nth(1.5)).toThrow("integer index")
})

test("count on an indexed locator reports presence, not the total match count", async () => {
  const rpc = new HasgardRpcClient("/unused")
  vi.spyOn(rpc, "send").mockResolvedValue({ count: 3 })
  const window = new HasgardWindow(rpc, "main")

  await expect(window.locator(".row").count()).resolves.toBe(3)
  await expect(window.locator(".row").nth(1).count()).resolves.toBe(1)
  await expect(window.locator(".row").nth(7).count()).resolves.toBe(0)
  await expect(window.locator(".row").last().count()).resolves.toBe(1)
})

test("waitFor on an indexed locator polls instead of waiting on the bare selector", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send")
  let counted = 0
  call.mockImplementation(async (method) => {
    if (method === "count") {
      counted += 1
      return { count: counted < 2 ? 1 : 4 }
    }
    throw new Error(`Unexpected method: ${method}`)
  })

  await new HasgardWindow(rpc, "main").locator(".row").nth(3).waitFor({ state: "attached", timeoutMs: 1_000 })

  expect(counted).toBe(2)
  expect(call).not.toHaveBeenCalledWith("wait", expect.anything())
})

test("isEnabled is the negation of the bridge's disabled verdict", async () => {
  const rpc = new HasgardRpcClient("/unused")
  vi.spyOn(rpc, "send").mockResolvedValue({ disabled: true })
  const locator = new HasgardWindow(rpc, "main").locator("#save")

  await expect(locator.isDisabled()).resolves.toBe(true)
  await expect(locator.isEnabled()).resolves.toBe(false)
})

test("boundingBox validates every numeric field", async () => {
  const rpc = new HasgardRpcClient("/unused")
  vi.spyOn(rpc, "send").mockResolvedValue({ x: 10, y: 20, width: 100 })

  await expect(new HasgardWindow(rpc, "main").locator("#save").boundingBox()).rejects.toThrow(
    "boundingBox.height must be a number"
  )
})

test("keeps resolution and action atomic for concurrent semantic locators in one window", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const methods: string[] = []
  let resolved = 0
  vi.spyOn(rpc, "send").mockImplementation(async (method) => {
    methods.push(method)
    if (method === "query") {
      resolved += 1
      return {
        elements: [{ ref: `e${resolved}`, role: "button", depth: 1, name: "Run" }]
      }
    }
    if (method === "click") return { ok: true }
    throw new Error(`Unexpected method: ${method}`)
  })
  const window = new HasgardWindow(rpc, "main")

  await Promise.all([
    window.getByRole("button", { name: "Run", exact: true }).click(),
    window.getByRole("button", { name: "Run", exact: true }).click()
  ])

  expect(methods).toEqual(["query", "click", "query", "click"])
})

// --- filter ---------------------------------------------------------------
//
// The failure these pin is specific: a CSS locator has a fast path that answers
// from the selector alone, and a filter makes that answer wrong. Both `count`
// and `waitFor` took that path when this was first written.

function filterableRpc(matches: string[], surviving: string[]) {
  const rpc = new HasgardRpcClient("/unused")
  const seen: string[] = []
  vi.spyOn(rpc, "send").mockImplementation(async (method, params) => {
    seen.push(method)
    if (method === "query") {
      return { elements: matches.map((ref, depth) => ({ ref, role: "listitem", depth })) }
    }
    if (method === "filter") {
      const refs = (params as { refs: string[] }).refs
      return {
        elements: refs.filter((ref) => surviving.includes(ref)).map((ref, depth) => ({ ref, role: "listitem", depth }))
      }
    }
    if (method === "count") return { count: matches.length }
    throw new Error(`Unexpected method: ${method}`)
  })
  return { rpc, seen }
}

test("count on a filtered CSS locator resolves elements instead of counting the selector", async () => {
  // The `count` op counts selector matches and knows nothing about text, so
  // taking its fast path here reports every match rather than the surviving one.
  const { rpc, seen } = filterableRpc(["e1", "e2", "e3"], ["e2"])
  const window = new HasgardWindow(rpc, "main")

  const total = await window.locator("li").filter({ hasText: "x" }).count()

  expect(total).toBe(1)
  expect(seen).not.toContain("count")
})

test("count on an unfiltered CSS locator keeps the single-round-trip fast path", async () => {
  const { rpc, seen } = filterableRpc(["e1", "e2", "e3"], [])
  const window = new HasgardWindow(rpc, "main")

  expect(await window.locator("li").count()).toBe(3)
  expect(seen).toEqual(["count"])
})

test("waitFor on a filtered locator polls its own count rather than the bare selector", async () => {
  // Waiting on the selector would resolve as soon as any match appeared, even
  // one the filter excludes.
  const { rpc, seen } = filterableRpc(["e1"], ["e1"])
  const window = new HasgardWindow(rpc, "main")

  await window.locator("li").filter({ hasText: "x" }).waitFor({ state: "attached", timeoutMs: 1_000 })

  expect(seen).not.toContain("wait")
})

test("filters accumulate so a chain applies every predicate", async () => {
  const { rpc, seen } = filterableRpc(["e1", "e2"], ["e1", "e2"])
  const window = new HasgardWindow(rpc, "main")

  await window.locator("li").filter({ hasText: "a" }).filter({ hasNotText: "b" }).count()

  expect(seen.filter((method) => method === "filter")).toHaveLength(2)
})

test("filter stops calling once nothing survives", async () => {
  const { rpc, seen } = filterableRpc(["e1"], [])
  const window = new HasgardWindow(rpc, "main")

  expect(await window.locator("li").filter({ hasText: "a" }).filter({ hasText: "b" }).count()).toBe(0)
  // The second filter has nothing to narrow; issuing it would be a wasted trip.
  expect(seen.filter((method) => method === "filter")).toHaveLength(1)
})

test("filter applies before nth so first() is the first surviving element", async () => {
  const rpc = new HasgardRpcClient("/unused")
  let acted: unknown
  vi.spyOn(rpc, "send").mockImplementation(async (method, params) => {
    if (method === "query") {
      return { elements: ["e1", "e2", "e3"].map((ref, depth) => ({ ref, role: "listitem", depth })) }
    }
    if (method === "filter") {
      // e1 is excluded, so the first survivor is e2.
      return { elements: ["e2", "e3"].map((ref, depth) => ({ ref, role: "listitem", depth })) }
    }
    if (method === "text") {
      acted = params
      return "second"
    }
    throw new Error(`Unexpected method: ${method}`)
  })

  const text = await new HasgardWindow(rpc, "main").locator("li").filter({ hasText: "x" }).first().textContent()

  // Indexing the unfiltered set first would have acted on e1.
  expect(acted).toEqual({ ref: "e2", window: "main" })
  expect(text).toBe("second")
})

test("filter without a predicate is rejected at the call site", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const window = new HasgardWindow(rpc, "main")

  expect(() => window.locator("li").filter({})).toThrow(/hasText or hasNotText/)
})

// --- setInputFiles --------------------------------------------------------

test("setInputFiles reads a path into a base64 payload and passes objects through", async () => {
  const { mkdtemp, writeFile } = await import("node:fs/promises")
  const { join } = await import("node:path")
  const { tmpdir } = await import("node:os")
  const dir = await mkdtemp(join(tmpdir(), "hasgard-unit-"))
  const path = join(dir, "note.txt")
  await writeFile(path, "hello")

  const rpc = new HasgardRpcClient("/unused")
  let sent: unknown
  vi.spyOn(rpc, "send").mockImplementation(async (method, params) => {
    if (method === "setInputFiles") {
      sent = (params as { files: unknown }).files
      return { ok: true, count: 2 }
    }
    throw new Error(`Unexpected method: ${method}`)
  })

  await new HasgardWindow(rpc, "main").locator("#upload").setInputFiles([path, { name: "inline.txt", data: "aGk=" }])

  expect(sent).toEqual([
    { name: "note.txt", data: Buffer.from("hello").toString("base64") },
    { name: "inline.txt", data: "aGk=" }
  ])
})

test("setInputFiles names a large file by path so the application reads it", async () => {
  const { mkdtemp, writeFile } = await import("node:fs/promises")
  const { join } = await import("node:path")
  const { tmpdir } = await import("node:os")
  const dir = await mkdtemp(join(tmpdir(), "hasgard-unit-"))
  const large = join(dir, "large.bin")
  const small = join(dir, "small.txt")
  await writeFile(large, Buffer.alloc(2 * 1024 * 1024, 1))
  await writeFile(small, "hi")

  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send").mockResolvedValue({ ok: true, count: 2 })

  await new HasgardWindow(rpc, "main").locator("#uploads").setInputFiles([large, small])

  // Past the inline budget every path travels as a path: one request cannot hold the data.
  expect(call).toHaveBeenCalledWith("setInputFiles", {
    selector: "#uploads",
    files: [
      { name: "large.bin", path: large },
      { name: "small.txt", path: small }
    ],
    window: "main"
  })
})

// --- dialogs --------------------------------------------------------------

test("dialogs.accept sends promptText only when one is supplied", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const sent: unknown[] = []
  vi.spyOn(rpc, "send").mockImplementation(async (_method, params) => {
    sent.push(params)
    return { action: "accept", promptText: null }
  })
  const window = new HasgardWindow(rpc, "main")

  await window.dialogs.accept()
  await window.dialogs.accept("typed")

  expect(sent[0]).toEqual({ action: "accept", window: "main" })
  expect(sent[1]).toEqual({ action: "accept", promptText: "typed", window: "main" })
})

test("dialogs.list rejects a policy the bridge could not have produced", async () => {
  // A malformed policy here means the two sides have drifted; surfacing it
  // beats handing the caller an object typed as something it is not.
  const rpc = new HasgardRpcClient("/unused")
  vi.spyOn(rpc, "send").mockResolvedValue({ dialogs: [], policy: { action: "maybe", promptText: null } })

  await expect(new HasgardWindow(rpc, "main").dialogs.list()).rejects.toThrow(/accept.*dismiss/)
})

test("dialogs.list parses a prompt record including its default and answer", async () => {
  const rpc = new HasgardRpcClient("/unused")
  vi.spyOn(rpc, "send").mockResolvedValue({
    dialogs: [
      {
        id: 1,
        timestamp: 1,
        type: "prompt",
        message: "Name?",
        accepted: true,
        defaultValue: "untitled",
        returned: "typed"
      }
    ],
    policy: { action: "accept", promptText: "typed" }
  })

  const listing = await new HasgardWindow(rpc, "main").dialogs.list()

  expect(listing.dialogs[0]).toEqual({
    id: 1,
    timestamp: 1,
    type: "prompt",
    message: "Name?",
    accepted: true,
    defaultValue: "untitled",
    returned: "typed"
  })
  expect(listing.policy).toEqual({ action: "accept", promptText: "typed" })
})

// --- clear ----------------------------------------------------------------

test("clear goes through fill so both fire the same events", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const sent: [string, unknown][] = []
  vi.spyOn(rpc, "send").mockImplementation(async (method, params) => {
    sent.push([method, params])
    return { ok: true }
  })

  await new HasgardWindow(rpc, "main").locator("#name").clear()

  expect(sent).toEqual([["fill", { selector: "#name", value: "", window: "main" }]])
})

// --- click options --------------------------------------------------------
//
// The client's only job here is serialization: unset options must not reach the
// bridge at all, because the bridge's defaults are the contract and an explicit
// `undefined`/`null` would either override them or trip validation.

function clickRecorder() {
  const rpc = new HasgardRpcClient("/unused")
  const sent: [string, unknown][] = []
  vi.spyOn(rpc, "send").mockImplementation(async (method, params) => {
    sent.push([method, params])
    return { ok: true }
  })
  return { rpc, sent }
}

test("a plain click sends no option keys, leaving the bridge defaults in force", async () => {
  const { rpc, sent } = clickRecorder()

  await new HasgardWindow(rpc, "main").locator("#save").click()

  expect(sent).toEqual([["click", { selector: "#save", window: "main" }]])
})

test("click forwards every option it was given", async () => {
  const { rpc, sent } = clickRecorder()

  await new HasgardWindow(rpc, "main")
    .locator("#row")
    .click({ modifiers: ["Shift"], button: "right", clickCount: 2, position: { x: 3, y: 4 } })

  expect(sent).toEqual([
    [
      "click",
      {
        selector: "#row",
        window: "main",
        modifiers: ["Shift"],
        button: "right",
        clickCount: 2,
        position: { x: 3, y: 4 }
      }
    ]
  ])
})

test("click forwards only the options set, not the whole shape", async () => {
  const { rpc, sent } = clickRecorder()

  await new HasgardWindow(rpc, "main").locator("#row").click({ modifiers: ["Meta"] })

  expect(sent).toEqual([["click", { selector: "#row", window: "main", modifiers: ["Meta"] }]])
})

test("a zero position is forwarded rather than treated as absent", async () => {
  const { rpc, sent } = clickRecorder()

  await new HasgardWindow(rpc, "main").locator("#canvas").click({ position: { x: 0, y: 0 } })

  expect(sent).toEqual([["click", { selector: "#canvas", window: "main", position: { x: 0, y: 0 } }]])
})

test("position is copied, so mutating the caller's object cannot alter a sent request", async () => {
  const { rpc, sent } = clickRecorder()
  const position = { x: 1, y: 2 }

  await new HasgardWindow(rpc, "main").locator("#canvas").click({ position })
  position.x = 999

  expect(sent).toEqual([["click", { selector: "#canvas", window: "main", position: { x: 1, y: 2 } }]])
})

test("dblclick is a click with clickCount 2, and keeps the other options", async () => {
  const { rpc, sent } = clickRecorder()

  await new HasgardWindow(rpc, "main").locator("#cell").dblclick({ modifiers: ["Alt"] })

  expect(sent).toEqual([["click", { selector: "#cell", window: "main", modifiers: ["Alt"], clickCount: 2 }]])
})

// --- frameLocator -----------------------------------------------------------
//
// A frame is a document to search in, not an element to search under, so these
// pin that the chain reaches every round trip a locator makes: the action, the
// count, the wait, and the query a role locator needs.

function frameRecorder(elements: { ref: string; role: string; name?: string }[] = []) {
  const rpc = new HasgardRpcClient("/unused")
  const sent: [string, unknown][] = []
  vi.spyOn(rpc, "send").mockImplementation(async (method, params) => {
    sent.push([method, params])
    if (method === "snapshot" || method === "query") {
      return { elements: elements.map((entry, depth) => ({ depth, ...entry })) }
    }
    if (method === "count") return { count: 2 }
    return { ok: true }
  })
  return { rpc, sent }
}

test("a frame-scoped action carries the frame chain alongside the selector", async () => {
  const { rpc, sent } = frameRecorder()

  await new HasgardWindow(rpc, "main").frameLocator("#checkout").locator("#pay").click()

  expect(sent).toEqual([["click", { selector: "#pay", window: "main", frame: ["#checkout"] }]])
})

test("nested frameLocator calls accumulate one selector per level, in order", async () => {
  const { rpc, sent } = frameRecorder()

  await new HasgardWindow(rpc, "main").frameLocator("#outer").frameLocator("#inner").locator("#field").fill("x")

  expect(sent).toEqual([["fill", { selector: "#field", window: "main", frame: ["#outer", "#inner"], value: "x" }]])
})

test("an unscoped locator sends no frame key at all", async () => {
  const { rpc, sent } = frameRecorder()

  await new HasgardWindow(rpc, "main").locator("#pay").click()

  expect(sent).toEqual([["click", { selector: "#pay", window: "main" }]])
})

test("count inside a frame counts in the frame document", async () => {
  const { rpc, sent } = frameRecorder()

  await expect(new HasgardWindow(rpc, "main").frameLocator("#list").locator(".row").count()).resolves.toBe(2)

  expect(sent).toEqual([["count", { selector: ".row", window: "main", frame: ["#list"] }]])
})

test("waitFor inside a frame waits on the frame document", async () => {
  const { rpc, sent } = frameRecorder()

  await new HasgardWindow(rpc, "main")
    .frameLocator("#list")
    .locator(".row")
    .waitFor({ state: "attached", timeoutMs: 100 })

  expect(sent).toEqual([["wait", { selector: ".row", window: "main", frame: ["#list"], gone: false, timeout: 100 }]])
})

test("a role locator inside a frame queries the frame, not the top document", async () => {
  const { rpc, sent } = frameRecorder([{ ref: "e1", role: "button", name: "Pay" }])

  await new HasgardWindow(rpc, "main")
    .frameLocator("#checkout")
    .getByRole("button", { name: "Pay", exact: true })
    .click()

  expect(sent[0]).toEqual([
    "query",
    { by: "role", value: "button", name: "Pay", exact: true, window: "main", frame: ["#checkout"] }
  ])
  // The action targets the resolved ref, which already identifies its document.
  expect(sent[1]).toEqual(["click", { ref: "e1", window: "main", frame: ["#checkout"] }])
})

test("a text locator inside a frame queries the frame document", async () => {
  const { rpc, sent } = frameRecorder([{ ref: "e1", role: "generic" }])

  await new HasgardWindow(rpc, "main").frameLocator("#pane").getByText("Total").click()

  expect(sent[0]).toEqual(["query", { by: "text", value: "Total", window: "main", frame: ["#pane"] }])
})

test("nth and filter preserve the frame chain", async () => {
  const { rpc, sent } = frameRecorder([{ ref: "e1", role: "listitem" }])

  await new HasgardWindow(rpc, "main").frameLocator("#list").locator(".row").nth(1).click()

  expect(sent).toEqual([["click", { selector: ".row", index: 1, window: "main", frame: ["#list"] }]])
})

test("the chain is copied, so a later nested call cannot mutate an earlier locator", async () => {
  const { rpc, sent } = frameRecorder()
  const outer = new HasgardWindow(rpc, "main").frameLocator("#outer")
  const locator = outer.locator("#field")
  outer.frameLocator("#inner")

  await locator.click()

  expect(sent).toEqual([["click", { selector: "#field", window: "main", frame: ["#outer"] }]])
})

test("frameLocator.snapshot scopes to the frame", async () => {
  const { rpc, sent } = frameRecorder([{ ref: "e1", role: "button" }])

  await new HasgardWindow(rpc, "main").frameLocator("#pane").snapshot({ interactive: true })

  expect(sent).toEqual([["snapshot", { window: "main", interactive: true, frame: ["#pane"] }]])
})

// --- routes -----------------------------------------------------------------
//
// Serialization again: an unset option must not reach the bridge, because the
// bridge's defaults are the contract and it validates what it receives.

function routeRecorder(reply: unknown = { id: 1, pattern: "**", action: "fulfill" }) {
  const rpc = new HasgardRpcClient("/unused")
  const sent: [string, unknown][] = []
  vi.spyOn(rpc, "send").mockImplementation(async (method, params) => {
    sent.push([method, params])
    return reply
  })
  return { rpc, sent }
}

test("fulfill sends only the options given, plus its action", async () => {
  const { rpc, sent } = routeRecorder()

  await new HasgardWindow(rpc, "main").routes.fulfill({ pattern: "**/api/user" })

  expect(sent).toEqual([["route.add", { pattern: "**/api/user", action: "fulfill", window: "main" }]])
})

test("fulfill forwards status, body, content type, method, and times", async () => {
  const { rpc, sent } = routeRecorder()

  await new HasgardWindow(rpc, "main").routes.fulfill({
    pattern: "**/api/user",
    method: "POST",
    times: 1,
    status: 503,
    body: "down",
    contentType: "application/json"
  })

  expect(sent).toEqual([
    [
      "route.add",
      {
        pattern: "**/api/user",
        method: "POST",
        times: 1,
        status: 503,
        body: "down",
        contentType: "application/json",
        action: "fulfill",
        window: "main"
      }
    ]
  ])
})

test("abort never sends a body or status, which would be meaningless", async () => {
  const { rpc, sent } = routeRecorder()

  await new HasgardWindow(rpc, "main").routes.abort({ pattern: "**/analytics/**" })

  expect(sent).toEqual([["route.add", { pattern: "**/analytics/**", action: "abort", window: "main" }]])
})

test("a zero status is forwarded rather than dropped as falsy", async () => {
  // 0 is rejected by the bridge, and it must be the bridge that says so --
  // dropping it here would silently fulfil with 200 instead.
  const { rpc, sent } = routeRecorder()

  await new HasgardWindow(rpc, "main").routes.fulfill({ pattern: "**", status: 0 })

  expect(sent).toEqual([["route.add", { pattern: "**", status: 0, action: "fulfill", window: "main" }]])
})

test("an empty body is forwarded rather than dropped as falsy", async () => {
  const { rpc, sent } = routeRecorder()

  await new HasgardWindow(rpc, "main").routes.fulfill({ pattern: "**", body: "" })

  expect(sent).toEqual([["route.add", { pattern: "**", body: "", action: "fulfill", window: "main" }]])
})

test("list parses rules and intercepted requests", async () => {
  const { rpc } = routeRecorder({
    routes: [{ id: 1, pattern: "**/api/user", method: null, action: "fulfill", status: 500, times: null, used: 2 }],
    intercepted: [
      {
        id: 7,
        timestamp: 1000,
        route_id: 1,
        method: "GET",
        url: "https://app.test/api/user",
        action: "fulfill",
        status: 500
      }
    ]
  })

  const listing = await new HasgardWindow(rpc, "main").routes.list()

  expect(listing.routes[0]).toEqual({
    id: 1,
    pattern: "**/api/user",
    method: null,
    action: "fulfill",
    status: 500,
    times: null,
    used: 2
  })
  expect(listing.intercepted[0]?.url).toBe("https://app.test/api/user")
})

test("list rejects an unknown action rather than passing it through", async () => {
  const { rpc } = routeRecorder({
    routes: [{ id: 1, pattern: "**", method: null, action: "continue", status: 200, times: null, used: 0 }],
    intercepted: []
  })

  await expect(new HasgardWindow(rpc, "main").routes.list()).rejects.toThrow(/must be "fulfill" or "abort"/)
})

test("clear reports how many rules were removed", async () => {
  const { rpc, sent } = routeRecorder({ removed: 3 })

  await expect(new HasgardWindow(rpc, "main").routes.clear()).resolves.toEqual({ removed: 3 })
  expect(sent).toEqual([["route.clear", { window: "main" }]])
})

test("video operations retain the selected window and propagate errors", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const call = vi.spyOn(rpc, "send")
  const window = new HasgardWindow(rpc, "settings")
  call.mockResolvedValueOnce({ status: "recording" })
  await window.startVideo({ outputPath: "/tmp/test.mp4", fps: 2, maxDurationMs: 1000 })
  expect(call).toHaveBeenLastCalledWith("video.start", {
    window: "settings",
    output_path: "/tmp/test.mp4",
    fps: 2,
    max_duration_ms: 1000
  })
  call.mockResolvedValueOnce({ output_path: "/tmp/test.mp4", frames: 2, duration_ms: 1000, byte_size: 300 })
  await expect(window.stopVideo()).resolves.toEqual({
    outputPath: "/tmp/test.mp4",
    frames: 2,
    durationMs: 1000,
    byteSize: 300
  })
  expect(call).toHaveBeenLastCalledWith("video.stop", { window: "settings" })
  call.mockRejectedValueOnce(new Error("encoder failed"))
  await expect(window.stopVideo()).rejects.toThrow("encoder failed")
})
