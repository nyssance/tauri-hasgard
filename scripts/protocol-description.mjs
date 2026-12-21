// Reads protocol/methods.json, the one description of every method's parameters and
// result, and renders what is generated from it: the form the validators embed, the
// TypeScript types, and the reference documentation.

const SCALARS = new Set(["string", "number", "integer", "uint", "boolean", "null", "json"])
const WINDOWS = new Set(["webview", "application"])

function fail(where, message) {
  throw new Error(`protocol/methods.json: ${where}: ${message}`)
}

function plainObject(value) {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

/** A field is written `"name"` or `"name?"`, with a type or `{ type, doc }` as its value. */
function field(key, value, where, needsDoc) {
  const optional = key.endsWith("?")
  const name = optional ? key.slice(0, -1) : key
  if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(name)) fail(where, `'${key}' is not a field name`)
  const described = plainObject(value) && "type" in value
  if (described) {
    for (const extra of Object.keys(value)) {
      if (extra !== "type" && extra !== "doc") fail(`${where}.${name}`, `unknown key '${extra}'`)
    }
  }
  const doc = described ? value.doc : undefined
  if (needsDoc && (typeof doc !== "string" || doc === "")) fail(`${where}.${name}`, "a parameter needs a 'doc'")
  return { name, optional, doc, type: described ? value.type : value }
}

function fields(object, where, needsDoc) {
  if (!plainObject(object)) fail(where, "must be an object of fields")
  const seen = new Map()
  for (const [key, value] of Object.entries(object)) {
    const entry = field(key, value, where, needsDoc)
    if (seen.has(entry.name)) fail(where, `'${entry.name}' is declared twice`)
    seen.set(entry.name, entry)
  }
  return [...seen.values()]
}

/** Checks a type expression and returns it with its object fields in the embedded form. */
function type(expression, where, names) {
  if (typeof expression === "string") {
    if (SCALARS.has(expression)) return expression
    if (expression.startsWith("#")) {
      if (!names.has(expression.slice(1))) fail(where, `unknown type '${expression}'`)
      return expression
    }
    fail(where, `unknown type '${expression}'`)
  }
  if (!plainObject(expression)) fail(where, "a type is a name or an object")
  const keys = Object.keys(expression)
  const kind = keys.find((key) => key !== "open")
  if (keys.length > 2 || (keys.length === 2 && !("open" in expression && "object" in expression))) {
    fail(where, `a type has one form, got ${keys.join(", ")}`)
  }
  if (kind === "enum") {
    const values = expression.enum
    if (!Array.isArray(values) || values.length === 0 || values.some((value) => typeof value !== "string")) {
      fail(where, "'enum' lists strings")
    }
    return { enum: values }
  }
  if (kind === "array") return { array: type(expression.array, `${where}[]`, names) }
  if (kind === "map") return { map: type(expression.map, `${where}{}`, names) }
  if (kind === "anyOf") {
    if (!Array.isArray(expression.anyOf) || expression.anyOf.length < 2) fail(where, "'anyOf' lists two or more types")
    return { anyOf: expression.anyOf.map((option, index) => type(option, `${where}|${index}`, names)) }
  }
  if (kind === "object") {
    const object = {}
    for (const entry of fields(expression.object, where, false)) {
      object[entry.name] = { type: type(entry.type, `${where}.${entry.name}`, names), optional: entry.optional }
    }
    return expression.open === true ? { object, open: true } : { object }
  }
  fail(where, `unknown type form '${kind}'`)
}

/**
 * The description as written, checked, with each method's mixins merged in.
 * `methods[name].params` is a list of `{ name, optional, doc, type }`.
 */
export function readDescription(text) {
  const source = JSON.parse(text)
  for (const key of Object.keys(source)) {
    if (!["mixins", "types", "methods"].includes(key)) fail("top level", `unknown key '${key}'`)
  }
  const names = new Set(Object.keys(source.types))
  const types = {}
  for (const [name, expression] of Object.entries(source.types)) {
    if (!/^[A-Z][A-Za-z0-9]*$/.test(name)) fail("types", `'${name}' is not a type name`)
    type(expression, `types.${name}`, names)
    types[name] = expression
  }
  const mixins = {}
  for (const [name, object] of Object.entries(source.mixins)) mixins[name] = fields(object, `mixins.${name}`, true)
  const methods = {}
  for (const [name, method] of Object.entries(source.methods)) {
    const where = `methods.${name}`
    for (const key of Object.keys(method)) {
      if (!["area", "window", "doc", "with", "open", "params", "result"].includes(key)) {
        fail(where, `unknown key '${key}'`)
      }
    }
    if (typeof method.area !== "string" || method.area === "") fail(where, "needs an 'area'")
    if (typeof method.doc !== "string" || method.doc === "") fail(where, "needs a 'doc'")
    const window = method.window ?? "webview"
    if (!WINDOWS.has(window)) fail(where, `'window' is one of ${[...WINDOWS].join(", ")}`)
    const params = new Map()
    for (const entry of fields(method.params ?? {}, `${where}.params`, true)) params.set(entry.name, entry)
    for (const mixin of method.with ?? []) {
      if (!mixins[mixin]) fail(where, `unknown mixin '${mixin}'`)
      for (const entry of mixins[mixin]) {
        if (params.has(entry.name)) fail(where, `'${entry.name}' is declared by the method and by '${mixin}'`)
        params.set(entry.name, entry)
      }
    }
    if (params.has("window")) fail(where, "'window' is implied and cannot be declared")
    for (const entry of params.values()) type(entry.type, `${where}.params.${entry.name}`, names)
    if (method.result === undefined) fail(where, "needs a 'result'")
    type(method.result, `${where}.result`, names)
    methods[name] = {
      area: method.area,
      window,
      doc: method.doc,
      open: method.open === true,
      params: [...params.values()],
      result: method.result
    }
  }
  return { types, methods }
}

/** What the validators embed: no documentation, every field as `{ type, optional }`. */
export function embedded(description) {
  const names = new Set(Object.keys(description.types))
  const types = {}
  for (const [name, expression] of Object.entries(description.types)) {
    types[name] = type(expression, `types.${name}`, names)
  }
  const methods = {}
  for (const [name, method] of Object.entries(description.methods)) {
    const params = {}
    for (const entry of method.params) {
      params[entry.name] = { type: type(entry.type, `${name}.${entry.name}`, names), optional: entry.optional }
    }
    methods[name] = { window: method.window, params, result: type(method.result, `${name}.result`, names) }
    if (method.open) methods[name].open = true
  }
  return { types, methods }
}

// --- TypeScript ---------------------------------------------------------------

function tsType(expression, indent) {
  if (typeof expression === "string") {
    if (expression.startsWith("#")) return expression.slice(1)
    if (expression === "integer" || expression === "uint") return "number"
    if (expression === "json") return "JsonValue"
    return expression
  }
  if (expression.enum) return expression.enum.map((value) => JSON.stringify(value)).join(" | ")
  if (expression.array) {
    const inner = tsType(expression.array, indent)
    return /[ |]/.test(inner) && !inner.startsWith("{") ? `(${inner})[]` : `${inner}[]`
  }
  if (expression.map) return `{ [key: string]: ${tsType(expression.map, indent)} }`
  if (expression.anyOf) return expression.anyOf.map((option) => tsType(option, indent)).join(" | ")
  const inner = `${indent}  `
  const lines = Object.entries(expression.object).map(([key, value]) => {
    const optional = key.endsWith("?")
    const name = optional ? key.slice(0, -1) : key
    const described = plainObject(value) && "type" in value
    return `${inner}${name}${optional ? "?" : ""}: ${tsType(described ? value.type : value, inner)}`
  })
  if (expression.open) lines.push(`${inner}[key: string]: JsonValue`)
  return lines.length === 0 ? "{}" : `{\n${lines.join("\n")}\n${indent}}`
}

export function typescript(description, banner) {
  const out = [banner, 'import type { JsonValue } from "./types.js"', ""]
  for (const [name, expression] of Object.entries(description.types)) {
    out.push(
      plainObject(expression) && expression.object
        ? `export interface ${name} ${tsType(expression, "")}`
        : `export type ${name} = ${tsType(expression, "")}`,
      ""
    )
  }
  out.push(
    "/** Every protocol method: the parameters it takes and the result it answers with. */",
    "export interface Methods {"
  )
  for (const [name, method] of Object.entries(description.methods)) {
    out.push(`  /** ${method.doc} */`, `  ${JSON.stringify(name)}: {`, "    params: {")
    out.push(
      method.window === "application"
        ? "      /** Narrows the call to one window where the method has a use for it. */"
        : "      /** The webview's label. Defaults to `main`. */",
      "      window?: string"
    )
    for (const entry of method.params) {
      out.push(
        `      /** ${entry.doc} */`,
        `      ${entry.name}${entry.optional ? "?" : ""}: ${tsType(entry.type, "      ")}${entry.optional ? " | null" : ""}`
      )
    }
    if (method.open) out.push("      [key: string]: JsonValue | undefined")
    out.push("    }", `    result: ${tsType(method.result, "    ")}`, "  }")
  }
  out.push("}", "", "export type MethodName = keyof Methods", "")
  out.push(
    "/** The description the client checks requests and results against. */",
    `export const PROTOCOL: ProtocolDescription = ${JSON.stringify(embedded(description))}`,
    "",
    "export type ProtocolType =",
    "  | string",
    "  | { enum: string[] }",
    "  | { array: ProtocolType }",
    "  | { map: ProtocolType }",
    "  | { anyOf: ProtocolType[] }",
    "  | { object: { [name: string]: ProtocolField }; open?: boolean }",
    "",
    "export interface ProtocolField {",
    "  type: ProtocolType",
    "  optional: boolean",
    "}",
    "",
    "export interface ProtocolDescription {",
    "  types: { [name: string]: ProtocolType }",
    "  methods: {",
    "    [name: string]: {",
    '      window: "webview" | "application"',
    "      params: { [name: string]: ProtocolField }",
    "      result: ProtocolType",
    "      open?: boolean",
    "    }",
    "  }",
    "}",
    ""
  )
  return out.join("\n")
}

// --- Documentation ------------------------------------------------------------

function docType(expression) {
  if (typeof expression === "string") {
    if (expression.startsWith("#")) return `[${expression.slice(1)}](#${expression.slice(1).toLowerCase()})`
    if (expression === "uint") return "integer ≥ 0"
    if (expression === "json") return "any JSON"
    return expression
  }
  if (expression.enum) return expression.enum.map((value) => `\`${value}\``).join(", ")
  if (expression.array) return `list of ${docType(expression.array)}`
  if (expression.map) return `object of ${docType(expression.map)}`
  if (expression.anyOf) return expression.anyOf.map(docType).join(" or ")
  const inner = Object.entries(expression.object).map(([key, value]) => {
    const described = plainObject(value) && "type" in value
    return `${key}: ${docType(described ? value.type : value)}`
  })
  if (expression.open) inner.push("…")
  return `{ ${inner.join(", ")} }`
}

const cell = (text) => text.replaceAll("|", String.raw`\|`)

function areas(description) {
  const byArea = new Map()
  for (const [name, method] of Object.entries(description.methods)) {
    if (!byArea.has(method.area)) byArea.set(method.area, [])
    byArea.get(method.area).push([name, method])
  }
  return byArea
}

/** The table of every method by area, for the protocol page. */
export function methodTable(description) {
  const rows = [...areas(description)].map(
    ([area, methods]) => `| ${area} | ${methods.map(([name]) => `\`${name}\``).join(", ")} |`
  )
  return ["| Area | Methods |", "| --- | --- |", ...rows].join("\n")
}

/** The reference page: every method's parameters and result, then the named types. */
export function reference(description, banner) {
  const out = [
    banner,
    "",
    "# Method reference",
    "",
    "Every method of the [protocol](protocol.md), with its parameters and what it answers.",
    "",
    "- Every method also takes `window`, a webview label. Where a method acts on a webview it defaults to `main`; the methods of the application as a whole (events, downloads, the clipboard, recording) need none.",
    "- A parameter marked optional may be left out or sent as `null`.",
    "- A parameter that is not listed is rejected with `-32602`, as is one of the wrong type.",
    "- A result object may carry fields beyond the ones listed.",
    ""
  ]
  for (const [area, methods] of areas(description)) {
    out.push(`## ${area}`, "")
    for (const [name, method] of methods) {
      out.push(`### \`${name}\``, "", method.doc, "")
      if (method.params.length > 0) {
        out.push("| Parameter | Type | |", "| --- | --- | --- |")
        for (const entry of method.params) {
          out.push(
            `| \`${entry.name}\` | ${cell(docType(entry.type))} | ${entry.optional ? "Optional. " : ""}${cell(entry.doc)} |`
          )
        }
        if (method.open) out.push("| … | any JSON | Any other field is kept as given. |")
        out.push("")
      }
      out.push(`Answers ${docType(method.result)}.`, "")
    }
  }
  out.push("## Types", "")
  for (const [name, expression] of Object.entries(description.types)) {
    out.push(`### ${name}`, "")
    if (plainObject(expression) && expression.object) {
      out.push("| Field | Type | |", "| --- | --- | --- |")
      for (const [key, value] of Object.entries(expression.object)) {
        const optional = key.endsWith("?")
        const described = plainObject(value) && "type" in value
        out.push(
          `| \`${optional ? key.slice(0, -1) : key}\` | ${cell(docType(described ? value.type : value))} | ${optional ? "Optional." : ""} |`
        )
      }
      if (expression.open) out.push("| … | any JSON | Any other field. |")
    } else {
      out.push(`${docType(expression)}.`)
    }
    out.push("")
  }
  return `${out.join("\n").trimEnd()}\n`
}
