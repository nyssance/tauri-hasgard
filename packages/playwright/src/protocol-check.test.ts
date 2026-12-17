import { mkdtempSync, readFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { afterEach, expect, test, vi } from "vitest"

import { checkParams, checkResult } from "./protocol-check.js"
import { PROTOCOL } from "./protocol-methods.js"
import { HasgardRpcClient } from "./rpc-client.js"

afterEach(() => {
  vi.unstubAllEnvs()
})

test("a parameter the method does not declare is refused", () => {
  expect(checkParams("click", { selector: "#a", colour: "red" })).toBe("click does not take 'colour'")
  expect(checkParams("url", { frame: ["#pane"] })).toBe("url does not take 'frame'")
  expect(checkParams("click", { selector: "#a", window: "second" })).toBeUndefined()
  // A key held as `undefined` is not sent.
  expect(checkParams("url", { frame: undefined })).toBeUndefined()
  expect(checkParams("record.add", { action: "click", timestamp: 3, selector: "#a" })).toBeUndefined()
})

test("a required parameter must be there and an optional one may be null", () => {
  expect(checkParams("eval", {})).toBe("eval requires 'script'")
  expect(checkParams("eval", undefined)).toBe("eval requires 'script'")
  expect(checkParams("eval", { script: null })).toBe("eval requires 'script'")
  expect(checkParams("snapshot", { selector: null, depth: 3 })).toBeUndefined()
  expect(checkParams("ping", undefined)).toBeUndefined()
})

test("each parameter has its type", () => {
  const refused: [string, Record<string, unknown>, string][] = [
    ["fill", { selector: "#a", value: 5 }, "fill: 'value' must be a string"],
    ["wait", { timeout: -1 }, "wait: 'timeout' must be a non-negative integer"],
    ["wait", { timeout: 1.5 }, "wait: 'timeout' must be a non-negative integer"],
    ["click", { selector: "#a", button: "back" }, `click: 'button' must be one of "left", "middle", "right"`],
    [
      "click",
      { selector: "#a", modifiers: ["Shift", "Hyper"] },
      `click: 'modifiers[1]' must be one of "Alt", "Control", "Meta", "Shift"`
    ],
    ["click", { selector: "#a", position: { x: 1 } }, "click: 'position.y' is required"],
    ["snapshot", { frame: 5 }, "snapshot: 'frame' must be a string or a list"],
    ["snapshot", { frame: ["#a", 5] }, "snapshot: 'frame' must be a string or a list"],
    ["wait", { url: { source: "a" } }, "wait: 'url' must be a string or an object"],
    ["drop", { selector: "#a", files: [{ name: "a.txt" }] }, "drop: 'files[0]' must be an object"]
  ]
  for (const [method, params, reason] of refused) expect(checkParams(method, params)).toBe(reason)
  expect(checkParams("snapshot", { frame: "#pane" })).toBeUndefined()
  expect(checkParams("snapshot", { frame: ["#outer", "#inner"] })).toBeUndefined()
  expect(checkParams("wait", { url: { source: "a", flags: "i" } })).toBeUndefined()
  expect(checkParams("click", { x: 100.5, y: 200 })).toBeUndefined()
})

test("a result may carry more than it declares but not less", () => {
  expect(checkResult("ping", { status: "ok", plugin_version: "1.0.0", extra: true })).toBeUndefined()
  expect(checkResult("ping", { status: "ok" })).toBe("ping: 'result.plugin_version' is required")
  expect(checkResult("url", 5)).toBe("url: 'result' must be a string")
  expect(checkResult("cookies.get", [])).toBeUndefined()
})

test("the client refuses a request before sending it, and an answer when asked to hold it to the description", async () => {
  const rpc = new HasgardRpcClient("/unused")
  const send = vi.spyOn(rpc, "send").mockResolvedValue(5)
  // @ts-expect-error The compiler refuses a parameter the method does not declare.
  await expect(rpc.call("url", { frame: ["#pane"] })).rejects.toThrow(
    "Hasgard request refused before it was sent: url does not take 'frame'"
  )
  expect(send).not.toHaveBeenCalled()

  await expect(rpc.call("url", { window: "main" })).resolves.toBe(5)
  vi.stubEnv("TAURI_HASGARD_CHECK_RESULTS", "1")
  await expect(rpc.call("url", { window: "main" })).rejects.toThrow(
    "Hasgard answer does not match the protocol description: url: 'result' must be a string"
  )

  // Given a path, every mismatch of a run is written there and the call goes on.
  const collected = join(mkdtempSync(join(tmpdir(), "hasgard-check-")), "mismatches.txt")
  vi.stubEnv("TAURI_HASGARD_CHECK_RESULTS", collected)
  await expect(rpc.call("url", { window: "main" })).resolves.toBe(5)
  await expect(rpc.call("title", { window: "main" })).resolves.toBe(5)
  expect(readFileSync(collected, "utf8")).toBe("url: 'result' must be a string\ntitle: 'result' must be a string\n")
})

test("the description covers the protocol", () => {
  expect(Object.keys(PROTOCOL.methods).length).toBeGreaterThan(80)
})
