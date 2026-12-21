// The bridge reads its parameters by name from one object. A name it reads that the
// protocol's description does not declare can never arrive: the plugin refuses the request
// first. This test reads the bridge's source and holds every such name to the description.
import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"

const source = readFileSync(new URL("./bridge.js", import.meta.url), "utf8")
const description = JSON.parse(readFileSync(new URL("../src/protocol-methods.json", import.meta.url), "utf8"))

// The functions of the bridge, each with its parameters' names and its body.
const lines = source.split("\n")
const functions = new Map()
for (let start = 0; start < lines.length; start++) {
  const declared = lines[start].match(/^ {2}(?:async )?function (\w+)\(([^)]*)\)/)
  if (!declared) continue
  const end = lines.indexOf("  }", start + 1)
  const params = declared[2].split(",").map((param) => param.split("=")[0].trim())
  functions.set(declared[1], { params, body: lines.slice(start, end + 1).join("\n") })
}

/**
 * The properties a function reads from one of its parameters, itself or through the
 * functions it hands that parameter to, in whichever position, plain or spread into an object.
 */
function reads(name, position = 0, seen = new Set()) {
  const key = `${name}/${position}`
  if (seen.has(key)) return new Set()
  seen.add(key)
  const { params, body } = functions.get(name)
  const param = params[position]
  const found = new Set()
  if (!param || !/^\w+$/.test(param)) return found
  for (const read of body.matchAll(new RegExp(`\\b${param}\\??\\.(\\w+)`, "g"))) found.add(read[1])
  const destructured = body.match(new RegExp(`const \\{([^}]+)\\} = ${param}\\b`))
  if (destructured) for (const part of destructured[1].split(",")) found.add(part.split(/[:=]/)[0].trim())
  const handed = new RegExp(`\\b(\\w+)\\(([^()]*?)(?:\\{\\s*\\.\\.\\.)?${param}\\s*[,)}]`, "g")
  for (const call of body.matchAll(handed)) {
    if (!functions.has(call[1]) || call[1] === name) continue
    // The arguments before it say which of the callee's parameters it becomes.
    const before = call[2].trim()
    const at = before === "" ? 0 : before.replace(/,\s*$/, "").split(",").length
    for (const inner of reads(call[1], at, seen)) found.add(inner)
  }
  return found
}

// The bridge's exports, as `key` or `key: function`.
const api = source.slice(source.indexOf("window.__HASGARD__ = {"))
const exported = [...api.slice(0, api.indexOf("\n  }")).matchAll(/^\s{4}(\w+)(?::\s*(\w+))?,?$/gm)].map((entry) => [
  entry[1],
  entry[2] ?? entry[1]
])

// Exports the plugin calls under another method's name.
const METHOD = {
  consoleLogs: "console.getLogs",
  clearLogs: "console.clear",
  networkRequests: "network.getRequests",
  clearNetwork: "network.clear",
  storageGet: "storage.get",
  storageSet: "storage.set",
  storageList: "storage.list",
  storageClear: "storage.clear",
  formDump: "forms.dump",
  dialogs: "dialog.list",
  clearDialogs: "dialog.clear",
  handleDialogs: "dialog.handle",
  nativeDialogs: "nativeDialog.list",
  clearNativeDialogs: "nativeDialog.clear",
  handleNativeDialogs: "nativeDialog.handle",
  route: "route.add",
  routes: "route.list",
  clearRoutes: "route.clear"
}
// Exports the plugin calls for itself, with parameters of its own making.
const INTERNAL = new Set(["_preparePress", "_waitPress", "_cancelPress", "resolve", "locationState", "screenshotArea"])
// Names a function reads that are not the caller's to give.
const NOT_PARAMETERS = new Set([
  // `dblclick` is `click` with a count of two, which it sets itself.
  "dblclick.clickCount"
])

test("the bridge reads no parameter the protocol does not declare", () => {
  expect(exported.length).toBeGreaterThan(50)
  const undeclared = []
  for (const [key, implementation] of exported) {
    if (INTERNAL.has(key)) continue
    const method = METHOD[key] ?? key
    const described = description.methods[method]
    expect(described, `the bridge exports ${key}, which is no method of the protocol`).toBeDefined()
    if (described.open) continue
    for (const name of reads(implementation)) {
      if (name === "window" || NOT_PARAMETERS.has(`${method}.${name}`) || name in described.params) continue
      undeclared.push(`${method}.${name}`)
    }
  }
  expect(undeclared).toEqual([])
})
