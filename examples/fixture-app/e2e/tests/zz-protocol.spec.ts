import { expect, test } from "../fixtures"

// The client holds every answer to the protocol's description, and the run fails on a
// method that was never answered. These are the methods no other test here has a reason
// to call through this client. The file is named to run last: it ends by closing a window.

const file = { name: "note.txt", type: "text/plain", data: Buffer.from("note").toString("base64") }

test("the rest of the protocol answers as it is described", async ({ hasgard, window }) => {
  await window.forms()
  await window.call("dblclick", { selector: "#dbl-target" })
  await window.locator("#search").type("abc")
  await window.locator("#save").dragTo(window.locator("#status"))
  await window.locator("#hit-pad").dragBy({ x: 4, y: 4 })
  await window.locator("#hit-pad").dropFiles([file])

  await window.clearConsole()
  await window.locator("#do-fetch").click()
  await window.networkRequests({ last: 5 })
  await window.clearNetwork()

  await hasgard.recorder.start()
  await hasgard.recorder.add({ action: "click", timestamp: 0, selector: "#save", window: "main" })
  expect((await hasgard.recorder.status()).active).toBe(true)
  expect((await hasgard.recorder.stop()).count).toBeGreaterThan(0)
})

test("a window is minimized, maximized, restored and closed", async ({ hasgard }) => {
  const settings = await hasgard.waitForWindowReady("settings", 'html[data-hasgard-ready="true"]', 10_000)
  await settings.minimize()
  await expect.poll(async () => (await settings.nativeState()).minimized).toBe(true)
  await settings.restore()
  await expect.poll(async () => (await settings.nativeState()).minimized).toBe(false)
  await settings.maximize()
  await settings.restore()
  await settings.close()
  await expect.poll(async () => (await hasgard.windows()).some((entry) => entry.label === "settings")).toBe(false)
})
