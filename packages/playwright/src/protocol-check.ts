import { PROTOCOL, type ProtocolType } from "./protocol-methods.js"

// The same check the plugin makes of a request on arrival, made before it is sent: a
// parameter the method does not take is an error here, not a request that reaches an
// application which may be older and ignore it.

function expected(type: ProtocolType): string {
  if (typeof type === "string") {
    switch (type) {
      case "string":
        return "a string"
      case "number":
        return "a number"
      case "integer":
        return "an integer"
      case "uint":
        return "a non-negative integer"
      case "boolean":
        return "a boolean"
      case "null":
        return "null"
      case "json":
        return "a JSON value"
      default:
        return expected(named(type))
    }
  }
  if ("enum" in type) return `one of ${type.enum.map((value) => JSON.stringify(value)).join(", ")}`
  if ("array" in type) return "a list"
  if ("anyOf" in type) return [...new Set(type.anyOf.map(expected))].join(" or ")
  return "an object"
}

function named(reference: string): ProtocolType {
  const type = PROTOCOL.types[reference.slice(1)]
  if (type === undefined) throw new Error(`The protocol description has no type ${reference}`)
  return type
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

/** Why the value is not of the type, or `undefined` when it is. */
function mismatch(type: ProtocolType, value: unknown, path: string): string | undefined {
  const wrong = () => `'${path}' must be ${expected(type)}`
  if (typeof type === "string") {
    switch (type) {
      case "string":
        return typeof value === "string" ? undefined : wrong()
      case "number":
        return typeof value === "number" && Number.isFinite(value) ? undefined : wrong()
      case "integer":
        return typeof value === "number" && Number.isInteger(value) ? undefined : wrong()
      case "uint":
        return typeof value === "number" && Number.isInteger(value) && value >= 0 ? undefined : wrong()
      case "boolean":
        return typeof value === "boolean" ? undefined : wrong()
      case "null":
        return value === null ? undefined : wrong()
      case "json":
        return undefined
      default:
        return mismatch(named(type), value, path)
    }
  }
  if ("enum" in type) return typeof value === "string" && type.enum.includes(value) ? undefined : wrong()
  if ("array" in type) {
    if (!Array.isArray(value)) return wrong()
    for (const [index, item] of value.entries()) {
      const reason = mismatch(type.array, item, `${path}[${index}]`)
      if (reason) return reason
    }
    return undefined
  }
  if ("map" in type) {
    if (!isObject(value)) return wrong()
    for (const [key, held] of Object.entries(value)) {
      const reason = mismatch(type.map, held, `${path}.${key}`)
      if (reason) return reason
    }
    return undefined
  }
  if ("anyOf" in type) return type.anyOf.some((option) => !mismatch(option, value, path)) ? undefined : wrong()
  if (!isObject(value)) return wrong()
  for (const [name, field] of Object.entries(type.object)) {
    const held = value[name]
    if (held === undefined || held === null) {
      if (!field.optional && held !== null) return `'${path}.${name}' is required`
      if (!field.optional) {
        const reason = mismatch(field.type, held, `${path}.${name}`)
        if (reason) return reason
      }
      continue
    }
    const reason = mismatch(field.type, held, `${path}.${name}`)
    if (reason) return reason
  }
  return undefined
}

/**
 * Why a request's parameters are not what the method takes, or `undefined` when they are.
 * A method the description does not have is left for the application to refuse.
 */
export function checkParams(method: string, params: Record<string, unknown> | undefined): string | undefined {
  const described = PROTOCOL.methods[method]
  if (!described) return undefined
  const given = params ?? {}
  if (!described.open) {
    // `undefined` is not sent: JSON has no such value.
    const unknown = Object.keys(given).find(
      (key) => key !== "window" && given[key] !== undefined && !(key in described.params)
    )
    if (unknown !== undefined) return `${method} does not take '${unknown}'`
  }
  for (const [name, field] of Object.entries(described.params)) {
    const value = given[name]
    if (value === undefined || value === null) {
      if (!field.optional) return `${method} requires '${name}'`
      continue
    }
    const reason = mismatch(field.type, value, name)
    if (reason) return `${method}: ${reason}`
  }
  return undefined
}

/** Why a result is not what the method answers with, or `undefined` when it is. */
export function checkResult(method: string, result: unknown): string | undefined {
  const described = PROTOCOL.methods[method]
  if (!described) return undefined
  const reason = mismatch(described.result, result, "result")
  return reason ? `${method}: ${reason}` : undefined
}
