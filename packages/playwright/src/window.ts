import { readFile, stat } from "node:fs/promises"
import { basename, resolve } from "node:path"

import { pollDelay, sleep } from "./poll.js"
import { MAX_REQUEST_BYTES } from "./protocol-limits.js"
import type { MethodName, Methods } from "./protocol-methods.js"
import type { HasgardRpcClient } from "./rpc-client.js"
import { HasgardRpcError } from "./rpc-client.js"
import type {
  BoundingBox,
  ClickOptions,
  ConsoleLogEntry,
  ConsoleLogOptions,
  Cookie,
  CookieFilter,
  CookieInit,
  DialogListing,
  DialogPolicy,
  DialogRecord,
  DiffChange,
  DiffOptions,
  Download,
  DragOffset,
  DropFile,
  DropFilePath,
  FileInput,
  FilterOptions,
  FormEntry,
  FormField,
  FormsDump,
  FulfillOptions,
  HasgardTarget,
  InterceptedRequest,
  JsonValue,
  LoadState,
  NativeDialogAnswer,
  NativeDialogListing,
  NativeDialogPolicy,
  NativeDialogRecord,
  NativeScreenshot,
  NativeScreenshotOptions,
  NativeWindowState,
  NetworkRequestEntry,
  NetworkRequestOptions,
  PressOptions,
  QueryDimension,
  RecordedEvent,
  RecorderEntry,
  RecorderResult,
  RecorderStatus,
  RoleQuery,
  RouteListing,
  RouteOptions,
  RouteRule,
  ScrollOptions,
  Snapshot,
  SnapshotDiff,
  SnapshotElement,
  SnapshotOptions,
  StorageEntry,
  StorageListing,
  StorageOptions,
  TextQuery,
  WaitForFunctionOptions,
  WaitForURLOptions,
  WaitOptions,
  WatchChanges,
  WatchNode,
  WatchOptions,
  WindowInfo,
  WindowState
} from "./types.js"

interface WindowLock {
  tail: Promise<void>
}

const locks = new WeakMap<HasgardRpcClient, Map<string, WindowLock>>()

function lockFor(rpc: HasgardRpcClient, label: string): WindowLock {
  let clientLocks = locks.get(rpc)
  if (!clientLocks) {
    clientLocks = new Map()
    locks.set(rpc, clientLocks)
  }
  let lock = clientLocks.get(label)
  if (!lock) {
    lock = { tail: Promise.resolve() }
    clientLocks.set(label, lock)
  }
  return lock
}

export const byRef = (ref: string): HasgardTarget => ({ ref })
export const bySelector = (selector: string): HasgardTarget => ({ selector })
export const byPoint = (x: number, y: number): HasgardTarget => ({ x, y })

function withWindow<P extends object>(window: string, params?: P): P & { window: string } {
  return { ...(params as P), window }
}

/**
 * Normalise file arguments into the `files` entries the plugin takes.
 *
 * Small files are read here, in the test process, and travel inline: that works
 * even when the app is sandboxed away from the test's files. Once the encoded
 * total would crowd the request limit, every path is sent as a path and the
 * application reads the files itself, which has no such limit.
 */
async function readFileInputs(files: FileInput | FileInput[]): Promise<(DropFile | DropFilePath)[]> {
  const list = Array.isArray(files) ? files : [files]
  let encoded = 0
  for (const entry of list) {
    encoded += typeof entry === "string" ? Math.ceil((await stat(entry)).size / 3) * 4 : entry.data.length
  }
  const inline = encoded <= MAX_REQUEST_BYTES / 2
  return Promise.all(
    list.map(async (entry) => {
      if (typeof entry !== "string") return entry
      if (!inline) return { name: basename(entry), path: resolve(entry) }
      return { name: basename(entry), data: (await readFile(entry)).toString("base64") }
    })
  )
}

function targetParams(target: HasgardTarget): Record<string, JsonValue> {
  if ("ref" in target) return { ref: target.ref }
  if ("selector" in target) {
    return target.index === undefined
      ? { selector: target.selector }
      : { selector: target.selector, index: target.index }
  }
  return { x: target.x, y: target.y }
}

/**
 * Serialize click options, omitting anything the caller left unset so the
 * bridge keeps applying its own defaults rather than receiving explicit nulls.
 */
function clickParams(options: ClickOptions): Record<string, JsonValue> {
  const params: Record<string, JsonValue> = {}
  if (options.modifiers !== undefined) params.modifiers = options.modifiers
  if (options.button !== undefined) params.button = options.button
  if (options.clickCount !== undefined) params.clickCount = options.clickCount
  if (options.position !== undefined) params.position = { ...options.position }
  return params
}

/**
 * Serialize a route rule, omitting what the caller left unset so the bridge
 * keeps applying its own defaults rather than validating explicit nulls.
 */
function routeParams(options: FulfillOptions | RouteOptions): Record<string, JsonValue> {
  const params: Record<string, JsonValue> = { pattern: options.pattern }
  if (options.method !== undefined) params.method = options.method
  if (options.times !== undefined) params.times = options.times
  if ("status" in options && options.status !== undefined) params.status = options.status
  if ("body" in options && options.body !== undefined) params.body = options.body
  if ("contentType" in options && options.contentType !== undefined) {
    params.contentType = options.contentType
  }
  return params
}

function parseRouteAction(value: unknown, context: string): "fulfill" | "abort" {
  const action = expectString(value, context)
  if (action !== "fulfill" && action !== "abort") {
    throw new Error(`${context} must be "fulfill" or "abort", got ${action}`)
  }
  return action
}

function parseRouteRule(value: unknown, index: number): RouteRule {
  const context = `route.list.routes[${index}]`
  const rule = expectRecord(value, context)
  return {
    id: expectNumber(rule.id, `${context}.id`),
    pattern: expectString(rule.pattern, `${context}.pattern`),
    method: expectNullableString(rule.method, `${context}.method`),
    action: parseRouteAction(rule.action, `${context}.action`),
    status: expectNumber(rule.status, `${context}.status`),
    times: rule.times === null ? null : expectNumber(rule.times, `${context}.times`),
    used: expectNumber(rule.used, `${context}.used`)
  }
}

function parseInterceptedRequest(value: unknown, index: number): InterceptedRequest {
  const context = `route.list.intercepted[${index}]`
  const entry = expectRecord(value, context)
  return {
    id: expectNumber(entry.id, `${context}.id`),
    timestamp: expectNumber(entry.timestamp, `${context}.timestamp`),
    route_id: expectNumber(entry.route_id, `${context}.route_id`),
    method: expectString(entry.method, `${context}.method`),
    url: expectString(entry.url, `${context}.url`),
    action: parseRouteAction(entry.action, `${context}.action`),
    status: expectNumber(entry.status, `${context}.status`)
  }
}

/** Resolve a possibly negative ordinal against a match count, Python-style. */
function absoluteIndex(index: number, total: number): number {
  return index < 0 ? total + index : index
}

function expectRecord(value: unknown, context: string): Record<string, unknown> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new Error(`${context} must be an object`)
  }
  return value as Record<string, unknown>
}

function expectString(value: unknown, context: string): string {
  if (typeof value !== "string") throw new Error(`${context} must be a string`)
  return value
}

function expectBoolean(value: unknown, context: string): boolean {
  if (typeof value !== "boolean") throw new Error(`${context} must be a boolean`)
  return value
}

function expectNumber(value: unknown, context: string): number {
  if (typeof value !== "number") throw new Error(`${context} must be a number`)
  return value
}

function parseNativeDialogPolicy(value: unknown): NativeDialogPolicy {
  const policy = expectRecord(value, "native dialog policy")
  const action = expectString(policy.action, "nativeDialog.policy.action")
  if (action !== "accept" && action !== "dismiss" && action !== "manual") {
    throw new Error(`Invalid Hasgard response: nativeDialog.policy.action is ${action}`)
  }
  return {
    action,
    paths: expectArray(policy.paths, "nativeDialog.policy.paths").map((path) =>
      expectString(path, "nativeDialog.policy.paths[]")
    ),
    button: expectNullableString(policy.button, "nativeDialog.policy.button")
  }
}

function parseDownload(value: unknown): Download {
  const download = expectRecord(value, "download")
  const state = expectString(download.state, "download.state")
  if (state !== "started" && state !== "finished" && state !== "failed") {
    throw new Error(`Invalid Hasgard response: download.state is ${state}`)
  }
  return {
    id: expectNumber(download.id, "download.id"),
    timestamp: expectNumber(download.timestamp, "download.timestamp"),
    window: expectString(download.window, "download.window"),
    url: expectString(download.url, "download.url"),
    path: expectNullableString(download.path, "download.path"),
    state
  }
}

function parseCookie(value: unknown): Cookie {
  const cookie = expectRecord(value, "cookie")
  const sameSite = expectNullableString(cookie.sameSite, "cookie.sameSite")
  if (sameSite !== null && sameSite !== "Strict" && sameSite !== "Lax" && sameSite !== "None") {
    throw new Error(`Invalid Hasgard response: cookie.sameSite is ${sameSite}`)
  }
  return {
    name: expectString(cookie.name, "cookie.name"),
    value: expectString(cookie.value, "cookie.value"),
    domain: expectNullableString(cookie.domain, "cookie.domain"),
    path: expectNullableString(cookie.path, "cookie.path"),
    expires: cookie.expires === null ? null : expectNumber(cookie.expires, "cookie.expires"),
    httpOnly: expectBoolean(cookie.httpOnly, "cookie.httpOnly"),
    secure: expectBoolean(cookie.secure, "cookie.secure"),
    sameSite
  }
}

function parseNativeWindowState(value: unknown): NativeWindowState {
  const state = expectRecord(value, "window state")
  return {
    label: expectString(state.label, "window.label"),
    x: expectNumber(state.x, "window.x"),
    y: expectNumber(state.y, "window.y"),
    width: expectNumber(state.width, "window.width"),
    height: expectNumber(state.height, "window.height"),
    scaleFactor: expectNumber(state.scaleFactor, "window.scaleFactor"),
    visible: expectBoolean(state.visible, "window.visible"),
    focused: expectBoolean(state.focused, "window.focused"),
    minimized: expectBoolean(state.minimized, "window.minimized"),
    maximized: expectBoolean(state.maximized, "window.maximized"),
    fullscreen: expectBoolean(state.fullscreen, "window.fullscreen")
  }
}

function expectArray(value: unknown, context: string): unknown[] {
  if (!Array.isArray(value)) throw new Error(`${context} must be an array`)
  return value
}

function expectNullableString(value: unknown, context: string): string | null {
  if (value === null) return null
  return expectString(value, context)
}

function optionalString(value: unknown, context: string): string | undefined {
  return value === undefined ? undefined : expectString(value, context)
}

function parseConsoleLogEntry(value: unknown, index: number): ConsoleLogEntry {
  const entry = expectRecord(value, `console.getLogs[${index}]`)
  return {
    id: expectNumber(entry.id, `console.getLogs[${index}].id`),
    timestamp: expectNumber(entry.timestamp, `console.getLogs[${index}].timestamp`),
    level: expectString(entry.level, `console.getLogs[${index}].level`),
    args: expectArray(entry.args, `console.getLogs[${index}].args`) as JsonValue[],
    source: expectNullableString(entry.source, `console.getLogs[${index}].source`)
  }
}

function parseNetworkRequestEntry(value: unknown, index: number): NetworkRequestEntry {
  const entry = expectRecord(value, `network.getRequests[${index}]`)
  return {
    id: expectNumber(entry.id, `network.getRequests[${index}].id`),
    timestamp: expectNumber(entry.timestamp, `network.getRequests[${index}].timestamp`),
    method: expectString(entry.method, `network.getRequests[${index}].method`),
    url: expectString(entry.url, `network.getRequests[${index}].url`),
    status: expectNumber(entry.status, `network.getRequests[${index}].status`),
    duration_ms: expectNumber(entry.duration_ms, `network.getRequests[${index}].duration_ms`),
    error: expectNullableString(entry.error, `network.getRequests[${index}].error`),
    request_size: expectNumber(entry.request_size, `network.getRequests[${index}].request_size`),
    response_size: expectNumber(entry.response_size, `network.getRequests[${index}].response_size`)
  }
}

function parseFormField(value: unknown, context: string): FormField {
  const field = expectRecord(value, context)
  const raw = field.value
  const parsed: FormField = {
    tag: expectString(field.tag, `${context}.tag`),
    type: expectNullableString(field.type, `${context}.type`),
    name: expectString(field.name, `${context}.name`),
    value: Array.isArray(raw)
      ? raw.map((option, index) => expectString(option, `${context}.value[${index}]`))
      : expectString(raw, `${context}.value`)
  }
  if (field.checked !== undefined) parsed.checked = expectBoolean(field.checked, `${context}.checked`)
  return parsed
}

function parseFormEntry(value: unknown, index: number): FormEntry {
  const context = `forms.dump.forms[${index}]`
  const form = expectRecord(value, context)
  const parsed: FormEntry = {
    id: expectString(form.id, `${context}.id`),
    name: expectString(form.name, `${context}.name`),
    action: expectString(form.action, `${context}.action`),
    method: expectString(form.method, `${context}.method`),
    fields: expectArray(form.fields, `${context}.fields`).map((field, fieldIndex) =>
      parseFormField(field, `${context}.fields[${fieldIndex}]`)
    )
  }
  if (form.fieldsTruncated !== undefined) {
    parsed.fieldsTruncated = expectBoolean(form.fieldsTruncated, `${context}.fieldsTruncated`)
  }
  return parsed
}

function parseWatchNode(value: unknown, context: string): WatchNode {
  const node = expectRecord(value, context)
  const parsed: WatchNode = { tag: expectString(node.tag, `${context}.tag`) }
  const id = optionalString(node.id, `${context}.id`)
  if (id !== undefined) parsed.id = id
  const className = optionalString(node.class, `${context}.class`)
  if (className !== undefined) parsed.class = className
  const text = optionalString(node.text, `${context}.text`)
  if (text !== undefined) parsed.text = text
  const attr = optionalString(node.attr, `${context}.attr`)
  if (attr !== undefined) parsed.attr = attr
  const attrValue = optionalString(node.value, `${context}.value`)
  if (attrValue !== undefined) parsed.value = attrValue
  return parsed
}

function parseWatchNodes(value: unknown, context: string): WatchNode[] {
  return expectArray(value, context).map((node, index) => parseWatchNode(node, `${context}[${index}]`))
}

function parseDiffChange(value: unknown, index: number): DiffChange {
  const change = expectRecord(value, `diff.changed[${index}]`)
  return {
    old: parseSnapshotElement(change.old, index),
    new: parseSnapshotElement(change.new, index),
    changes: expectArray(change.changes, `diff.changed[${index}].changes`).map((entry, entryIndex) =>
      expectString(entry, `diff.changed[${index}].changes[${entryIndex}]`)
    )
  }
}

function parseRecorderEntry(value: unknown, index: number): RecorderEntry {
  const entry = expectRecord(value, `record.stop.entries[${index}]`)
  return {
    ...(entry as Record<string, JsonValue>),
    action: expectString(entry.action, `record.stop.entries[${index}].action`),
    timestamp: expectNumber(entry.timestamp, `record.stop.entries[${index}].timestamp`)
  }
}

export class HasgardApplication {
  readonly rpc: HasgardRpcClient

  constructor(rpc: HasgardRpcClient) {
    this.rpc = rpc
  }

  async ping(): Promise<{ status: string; plugin_version: string }> {
    const value = expectRecord(await this.rpc.call("ping"), "ping result")
    return {
      status: expectString(value.status, "ping.status"),
      plugin_version: expectString(value.plugin_version, "ping.plugin_version")
    }
  }

  /**
   * Emit a Tauri event to the application, as its backend would. Naming a
   * window delivers it to that window only; otherwise every listener hears it.
   */
  async emit(event: string, payload: JsonValue = null, options: { window?: string } = {}): Promise<void> {
    await this.rpc.call(
      "event.emit",
      options.window === undefined ? { event, payload } : { event, payload, window: options.window }
    )
  }

  /** The Tauri events the application emits: record them, then read what was recorded. */
  readonly events = {
    /** Start recording `event`. Emissions before this call are not seen. */
    listen: async (event: string): Promise<void> => {
      await this.rpc.call("event.listen", { event })
    },
    unlisten: async (event: string): Promise<void> => {
      await this.rpc.call("event.unlisten", { event })
    },
    /** Recorded events, oldest first, optionally one name and only those after `sinceId`. */
    list: async (filter: { event?: string; sinceId?: number } = {}): Promise<RecordedEvent[]> => {
      const value = expectRecord(await this.rpc.call("event.list", { ...filter }), "event.list result")
      return expectArray(value.events, "event.list.events").map((entry, index) => {
        const event = expectRecord(entry, `events[${index}]`)
        return {
          id: expectNumber(event.id, `events[${index}].id`),
          timestamp: expectNumber(event.timestamp, `events[${index}].timestamp`),
          event: expectString(event.event, `events[${index}].event`),
          payload: event.payload as JsonValue
        }
      })
    },
    clear: async (): Promise<void> => {
      await this.rpc.call("event.clear")
    }
  }

  /** The last event of each name that `waitForEvent` resolved with. */
  private readonly eventCursor = new Map<string, number>()

  /**
   * Wait for the application to emit `event` and resolve with it. Each recorded
   * event answers one call, so the call may come before the action that emits
   * or after it, once the event is being recorded: the first call for a name
   * starts recording it, as `events.listen` does. One nobody waited for answers
   * the next call: start a test from `events.clear()`. `sinceId` sets the place
   * to wait from instead.
   */
  async waitForEvent(event: string, options: { timeoutMs?: number; sinceId?: number } = {}): Promise<RecordedEvent> {
    const timeoutMs = options.timeoutMs ?? 5_000
    await this.events.listen(event)
    const deadline = Date.now() + timeoutMs
    for (let attempt = 0; Date.now() <= deadline; attempt++) {
      const sinceId = options.sinceId ?? this.eventCursor.get(event) ?? 0
      const [first] = await this.events.list({ event, sinceId })
      // A call waiting alongside may have taken this one while the list was read.
      const taken = options.sinceId === undefined && first && first.id <= (this.eventCursor.get(event) ?? 0)
      if (first && !taken) {
        if (options.sinceId === undefined) this.eventCursor.set(event, first.id)
        return first
      }
      await sleep(pollDelay(attempt, deadline) || 1)
    }
    throw new Error(`The application did not emit "${event}" within ${timeoutMs}ms`)
  }

  /**
   * The files webviews download. The application reports them through its own
   * download hook, so this works where it passes Hasgard's observer to
   * `on_download`; elsewhere each call rejects and says so.
   */
  readonly downloads = {
    /** Every download seen so far, or one window's. */
    list: async (window?: string): Promise<Download[]> => {
      const value = expectRecord(await this.rpc.call("downloads.list", window ? { window } : {}), "downloads.list")
      return expectArray(value.downloads, "downloads.list.downloads").map(parseDownload)
    },
    /** Send later downloads to `directory`, or back to their own destination with `null`. */
    setDirectory: async (directory: string | null): Promise<void> => {
      await this.rpc.call("downloads.setDirectory", { path: directory })
    },
    /** Forget the downloads that have ended: every window's, or one window's. */
    clear: async (window?: string): Promise<void> => {
      await this.rpc.call("downloads.clear", window ? { window } : {})
    }
  }

  /** The downloads `waitForDownload` has resolved with, in one run of the application. */
  private downloadsGiven: { session: number; ids: Set<number> } | null = null

  /**
   * Wait for a download to finish and resolve with it. Each finished download
   * answers one call, whether it finishes before or after the call, so the call
   * may come before the action that downloads or after it. A download nobody
   * waited for answers the next call: start a test from `downloads.clear()`.
   * `sinceId` waits for one started after that id instead.
   */
  async waitForDownload(options: { timeoutMs?: number; sinceId?: number; window?: string } = {}): Promise<Download> {
    const params: Record<string, JsonValue> = {}
    if (options.window !== undefined) params.window = options.window
    if (options.sinceId !== undefined) {
      if (options.timeoutMs !== undefined) params.timeout = options.timeoutMs
      return parseDownload(await this.rpc.call("downloads.wait", { ...params, sinceId: options.sinceId }))
    }
    const timeoutMs = options.timeoutMs ?? 10_000
    const deadline = Date.now() + timeoutMs
    for (;;) {
      // Ids are counted from one in each run of the application.
      const listing = expectRecord(await this.rpc.call("downloads.list", {}), "downloads.list")
      const session = expectNumber(listing.session, "downloads.list.session")
      if (this.downloadsGiven?.session !== session) this.downloadsGiven = { session, ids: new Set() }
      const given = this.downloadsGiven
      const download = parseDownload(
        await this.rpc.call("downloads.wait", {
          ...params,
          session,
          except: [...given.ids],
          timeout: Math.max(0, deadline - Date.now())
        })
      )
      // Another call that was waiting at the same time may have been answered with this one.
      if (!given.ids.has(download.id)) {
        given.ids.add(download.id)
        return download
      }
    }
  }

  /** The system clipboard's text, or null when it holds none. */
  async clipboardText(): Promise<string | null> {
    const value = expectRecord(await this.rpc.call("clipboard.read"), "clipboard.read result")
    return expectNullableString(value.text, "clipboard.text")
  }

  /** Replace the system clipboard's content. It is shared with whoever uses the machine: restore what you found. */
  async setClipboardText(text: string): Promise<void> {
    await this.rpc.call("clipboard.write", { text })
  }

  async windows(): Promise<WindowInfo[]> {
    const value = expectRecord(await this.rpc.call("windows.list"), "windows.list result")
    if (!Array.isArray(value.windows)) throw new Error("windows.list.windows must be an array")
    return value.windows.map((entry, index) => {
      const window = expectRecord(entry, `windows[${index}]`)
      const info: WindowInfo = {
        label: expectString(window.label, `windows[${index}].label`),
        url: expectString(window.url, `windows[${index}].url`),
        title: expectString(window.title, `windows[${index}].title`)
      }
      if (window.window_label !== undefined) {
        info.windowLabel = expectString(window.window_label, `windows[${index}].window_label`)
      }
      if (window.native_id !== undefined) {
        info.nativeId = expectNumber(window.native_id, `windows[${index}].native_id`)
      }
      return info
    })
  }

  async waitForWindow(label: string, timeoutMs: number): Promise<HasgardWindow> {
    const deadline = Date.now() + timeoutMs
    while (Date.now() <= deadline) {
      if ((await this.windows()).some((window) => window.label === label)) {
        const window = this.window(label)
        try {
          const state = await window.state()
          if (state.url !== "about:blank" && state.readyState !== "loading") return window
        } catch (error) {
          if (!(error instanceof HasgardRpcError) || error.code !== -32002) throw error
        }
      }
      await new Promise((resolve) => setTimeout(resolve, 50))
    }
    throw new Error(`Window '${label}' did not finish loading within ${timeoutMs}ms`)
  }

  async waitForWindowReady(label: string, readySelector: string, timeoutMs: number): Promise<HasgardWindow> {
    const window = await this.waitForWindow(label, timeoutMs)
    const deadline = Date.now() + timeoutMs
    while (Date.now() <= deadline) {
      if ((await window.locator(readySelector).count()) === 1) return window
      await new Promise((resolve) => setTimeout(resolve, 50))
    }
    throw new Error(`Window '${label}' did not match ready selector '${readySelector}' within ${timeoutMs}ms`)
  }

  window(label: string): HasgardWindow {
    return new HasgardWindow(this.rpc, label)
  }

  /**
   * Action recorder. Captures the RPC calls this connection makes into a
   * replayable scenario — this is not video capture.
   */
  readonly recorder = {
    start: async (): Promise<void> => {
      await this.rpc.call("record.start")
    },
    stop: async (): Promise<RecorderResult> => {
      const value = expectRecord(await this.rpc.call("record.stop"), "record.stop result")
      return {
        entries: expectArray(value.entries, "record.stop.entries").map(parseRecorderEntry),
        count: expectNumber(value.count, "record.stop.count")
      }
    },
    status: async (): Promise<RecorderStatus> => {
      const value = expectRecord(await this.rpc.call("record.status"), "record.status result")
      return {
        active: expectBoolean(value.active, "record.status.active"),
        count: expectNumber(value.count, "record.status.count"),
        elapsed_ms: expectNumber(value.elapsed_ms, "record.status.elapsed_ms")
      }
    },
    add: async (entry: RecorderEntry): Promise<void> => {
      await this.rpc.call("record.add", entry)
    }
  }
}

export class HasgardWindow {
  readonly label: string
  private readonly rpc: HasgardRpcClient

  constructor(rpc: HasgardRpcClient, label: string) {
    this.rpc = rpc
    this.label = label
  }

  locator(selector: string): HasgardLocator {
    return new HasgardLocator(this, { kind: "selector", selector })
  }

  getByRole(role: string, query: RoleQuery = {}): HasgardLocator {
    return new HasgardLocator(this, { kind: "role", role, query })
  }

  /**
   * Locate by visible text. Matching runs in the page against the live DOM, not
   * against a snapshot's `name`: that field collapses aria-label, alt, `<label>`,
   * placeholder, and text into one 50-character string, so a button with an
   * aria-label would never be findable by the text it actually shows.
   */
  getByText(text: string, query: TextQuery = {}): HasgardLocator {
    return new HasgardLocator(this, { kind: "query", by: "text", value: text, query })
  }

  getByLabel(text: string, query: TextQuery = {}): HasgardLocator {
    return new HasgardLocator(this, { kind: "query", by: "label", value: text, query })
  }

  getByPlaceholder(text: string, query: TextQuery = {}): HasgardLocator {
    return new HasgardLocator(this, { kind: "query", by: "placeholder", value: text, query })
  }

  getByAltText(text: string, query: TextQuery = {}): HasgardLocator {
    return new HasgardLocator(this, { kind: "query", by: "alt", value: text, query })
  }

  getByTitle(text: string, query: TextQuery = {}): HasgardLocator {
    return new HasgardLocator(this, { kind: "query", by: "title", value: text, query })
  }

  /** Test ids always match exactly, so `save` cannot select `save-draft`. */
  getByTestId(testId: string): HasgardLocator {
    return new HasgardLocator(this, { kind: "query", by: "testid", value: testId, query: {} })
  }

  /**
   * Scope locators to a same-origin `<iframe>`.
   *
   * Cross-origin frames are out of reach: the same-origin policy binds injected
   * script exactly as it binds the page's own, so no bridge can see into a
   * third-party payment or OAuth frame. Those raise an error naming the origin
   * problem rather than reporting a missing element.
   */
  frameLocator(selector: string): HasgardFrameLocator {
    return new HasgardFrameLocator(this, [selector])
  }

  async snapshot(options: SnapshotOptions = {}): Promise<Snapshot> {
    const raw = expectRecord(
      await this.rpc.call("snapshot", withWindow(this.label, options as Record<string, JsonValue>)),
      "snapshot result"
    )
    if (!Array.isArray(raw.elements)) throw new Error("snapshot.elements must be an array")
    return {
      elements: raw.elements.map((entry, index) => parseSnapshotElement(entry, index))
    }
  }

  async state(): Promise<WindowState> {
    const value = expectRecord(await this.rpc.call("state", withWindow(this.label)), "state result")
    const viewport = expectRecord(value.viewport, "state.viewport")
    const scroll = expectRecord(value.scroll, "state.scroll")
    return {
      url: expectString(value.url, "state.url"),
      title: expectString(value.title, "state.title"),
      readyState: expectString(value.readyState, "state.readyState"),
      viewport: {
        width: expectNumber(viewport.width, "state.viewport.width"),
        height: expectNumber(viewport.height, "state.viewport.height")
      },
      scroll: {
        x: expectNumber(scroll.x, "state.scroll.x"),
        y: expectNumber(scroll.y, "state.scroll.y")
      },
      plugin_version: expectString(value.plugin_version, "state.plugin_version")
    }
  }

  async url(): Promise<string> {
    return expectString(await this.rpc.call("url", withWindow(this.label)), "url result")
  }

  async title(): Promise<string> {
    return expectString(await this.rpc.call("title", withWindow(this.label)), "title result")
  }

  /** Cookies in this webview's store, `HttpOnly` ones included. */
  async cookies(filter: CookieFilter = {}): Promise<Cookie[]> {
    const value = await this.rpc.call("cookies.get", withWindow(this.label, { ...filter }))
    return expectArray(value, "cookies result").map(parseCookie)
  }

  /** Write a cookie to the store, for example to start a test signed in. */
  async setCookie(cookie: CookieInit): Promise<Cookie> {
    return parseCookie(await this.rpc.call("cookies.set", withWindow(this.label, { ...cookie })))
  }

  /** Delete the cookies matching every filter given, or all of them. Resolves with how many were removed. */
  async clearCookies(filter: CookieFilter & { domain?: string } = {}): Promise<number> {
    const value = expectRecord(await this.rpc.call("cookies.clear", withWindow(this.label, { ...filter })), "result")
    return expectNumber(value.removed, "cookies.removed")
  }

  /** The native window's position, size and flags. */
  async nativeState(): Promise<NativeWindowState> {
    return parseNativeWindowState(await this.rpc.call("window.state", withWindow(this.label)))
  }

  /**
   * Set the content size in logical pixels. The window manager applies it
   * asynchronously, so poll `nativeState` for the size a layout depends on.
   */
  async setSize(width: number, height: number): Promise<NativeWindowState> {
    return parseNativeWindowState(await this.rpc.call("window.resize", withWindow(this.label, { width, height })))
  }

  /** Move the window; `x` and `y` are logical pixels from the screen origin. */
  async setPosition(x: number, y: number): Promise<NativeWindowState> {
    return parseNativeWindowState(await this.rpc.call("window.move", withWindow(this.label, { x, y })))
  }

  async minimize(): Promise<NativeWindowState> {
    return parseNativeWindowState(await this.rpc.call("window.minimize", withWindow(this.label)))
  }

  async maximize(): Promise<NativeWindowState> {
    return parseNativeWindowState(await this.rpc.call("window.maximize", withWindow(this.label)))
  }

  /** Return a minimized or maximized window to its ordinary size. */
  async restore(): Promise<NativeWindowState> {
    return parseNativeWindowState(await this.rpc.call("window.restore", withWindow(this.label)))
  }

  /** Ask the native window to close, as its close button would. */
  async close(): Promise<void> {
    await this.rpc.call("window.close", withWindow(this.label))
  }

  /**
   * Navigate this webview by assigning `location.href`. Unlike Playwright's
   * `goto`, this does not wait for the load to finish and returns no response —
   * follow it with `waitFor` or `waitForWindowReady`.
   */
  async navigate(url: string): Promise<void> {
    await this.rpc.call("navigate", withWindow(this.label, { url }))
  }

  /** Scroll the document by a relative amount, or to `top`/`bottom`. */
  async scrollBy(options: ScrollOptions): Promise<void> {
    await this.rpc.call("scroll", withWindow(this.label, options as unknown as Record<string, JsonValue>))
  }

  async press(key: string, options?: PressOptions): Promise<void> {
    const params: Methods["press"]["params"] = { key }
    if (options) {
      if (options.completion !== undefined) params.completion = options.completion
      if (options.waitFor !== undefined) params.waitFor = options.waitFor
      if (options.timeoutMs !== undefined) params.timeout = options.timeoutMs
    }
    await this.rpc.call("press", withWindow(this.label, params))
  }

  async diff(options: DiffOptions = {}): Promise<SnapshotDiff> {
    const { reference, ...snapshotOptions } = options
    const params: Record<string, JsonValue> = { ...(snapshotOptions as Record<string, JsonValue>) }
    if (reference) params.reference = reference as unknown as JsonValue
    const value = expectRecord(await this.rpc.call("diff", withWindow(this.label, params)), "diff result")
    return {
      added: expectArray(value.added, "diff.added").map(parseSnapshotElement),
      removed: expectArray(value.removed, "diff.removed").map(parseSnapshotElement),
      changed: expectArray(value.changed, "diff.changed").map(parseDiffChange)
    }
  }

  /**
   * Poll a JavaScript expression in the webview until it returns a truthy
   * value, and return that value. The expression is polled rather than driven
   * by DOM mutations, so predicates that flip on a timer or a resolved fetch
   * are caught too. A predicate that throws rejects instead of being retried.
   */
  async waitForFunction<T = JsonValue>(expression: string, options: WaitForFunctionOptions = {}): Promise<T> {
    const params: Record<string, JsonValue> = { expression }
    if (options.timeoutMs !== undefined) params.timeout = options.timeoutMs
    if (options.pollMs !== undefined) params.poll = options.pollMs
    const value = expectRecord(await this.rpc.call("wait", withWindow(this.label, params)), "wait result")
    return value.value as T
  }

  /**
   * Wait until the window is at `url`. A string is a glob in which `*` stays
   * within a path segment and `**` crosses them; a `RegExp` is tested against
   * the whole URL. The wait is held by the application, not by the page, so it
   * survives the navigation that reaches the URL.
   */
  async waitForURL(url: string | RegExp, options: WaitForURLOptions = {}): Promise<void> {
    const params: Record<string, JsonValue> = {
      url: url instanceof RegExp ? { source: url.source, flags: url.flags } : url
    }
    if (options.waitUntil !== undefined) params.load = options.waitUntil
    if (options.timeoutMs !== undefined) params.timeout = options.timeoutMs
    await this.rpc.call("wait", withWindow(this.label, params))
  }

  /** Wait until the current document has reached `state`, across a navigation in progress. */
  async waitForLoadState(state: LoadState = "load", options: { timeoutMs?: number } = {}): Promise<void> {
    const params: Record<string, JsonValue> = { load: state }
    if (options.timeoutMs !== undefined) params.timeout = options.timeoutMs
    await this.rpc.call("wait", withWindow(this.label, params))
  }

  /** Observe DOM mutations until they settle, or reject when nothing changes. */
  async watch(options: WatchOptions = {}, frame?: string[]): Promise<WatchChanges> {
    const params: Record<string, JsonValue> = {}
    if (frame) params.frame = frame
    if (options.selector !== undefined) params.selector = options.selector
    if (options.timeoutMs !== undefined) params.timeout = options.timeoutMs
    if (options.stableMs !== undefined) params.stable = options.stableMs
    if (options.requireMutation !== undefined) params.requireMutation = options.requireMutation
    const value = expectRecord(await this.rpc.call("watch", withWindow(this.label, params)), "watch result")
    return {
      added: parseWatchNodes(value.added, "watch.added"),
      removed: parseWatchNodes(value.removed, "watch.removed"),
      modified: parseWatchNodes(value.modified, "watch.modified"),
      truncated: expectBoolean(value.truncated, "watch.truncated")
    }
  }

  async consoleLogs(options: ConsoleLogOptions = {}): Promise<ConsoleLogEntry[]> {
    const value = await this.rpc.call(
      "console.getLogs",
      withWindow(this.label, options as unknown as Record<string, JsonValue>)
    )
    return expectArray(value, "console.getLogs result").map(parseConsoleLogEntry)
  }

  async clearConsole(): Promise<void> {
    await this.rpc.call("console.clear", withWindow(this.label))
  }

  async networkRequests(options: NetworkRequestOptions = {}): Promise<NetworkRequestEntry[]> {
    const value = await this.rpc.call(
      "network.getRequests",
      withWindow(this.label, options as unknown as Record<string, JsonValue>)
    )
    return expectArray(value, "network.getRequests result").map(parseNetworkRequestEntry)
  }

  async clearNetwork(): Promise<void> {
    await this.rpc.call("network.clear", withWindow(this.label))
  }

  /** `localStorage` by default; pass `{ session: true }` for `sessionStorage`. */
  readonly storage = {
    get: async (key: string, options: StorageOptions = {}): Promise<string | null> => {
      const value = expectRecord(
        await this.rpc.call("storage.get", withWindow(this.label, { key, ...options })),
        "storage.get result"
      )
      if (!expectBoolean(value.found, "storage.get.found")) return null
      return expectString(value.value, "storage.get.value")
    },
    set: async (key: string, value: string, options: StorageOptions = {}): Promise<void> => {
      await this.rpc.call("storage.set", withWindow(this.label, { key, value, ...options }))
    },
    list: async (options: StorageOptions = {}): Promise<StorageListing> => {
      const value = expectRecord(
        await this.rpc.call("storage.list", withWindow(this.label, { ...options })),
        "storage.list result"
      )
      return {
        entries: expectArray(value.entries, "storage.list.entries").map((entry, index): StorageEntry => {
          const parsed = expectRecord(entry, `storage.list.entries[${index}]`)
          return {
            key: expectString(parsed.key, `storage.list.entries[${index}].key`),
            value: expectString(parsed.value, `storage.list.entries[${index}].value`)
          }
        }),
        truncated: expectBoolean(value.truncated, "storage.list.truncated")
      }
    },
    clear: async (options: StorageOptions = {}): Promise<void> => {
      await this.rpc.call("storage.clear", withWindow(this.label, { ...options }))
    }
  }

  async forms(selector?: string, frame?: string[]): Promise<FormsDump> {
    const params: Record<string, JsonValue> = {}
    if (selector) params.selector = selector
    if (frame) params.frame = frame
    const value = expectRecord(await this.rpc.call("forms.dump", withWindow(this.label, params)), "forms.dump result")
    return {
      forms: expectArray(value.forms, "forms.dump.forms").map(parseFormEntry),
      truncated: expectBoolean(value.truncated, "forms.dump.truncated")
    }
  }

  async evaluate<T>(script: string): Promise<T> {
    return (await this.rpc.call("eval", withWindow(this.label, { script }))) as T
  }

  async invoke<T>(command: string, args: Record<string, JsonValue>): Promise<T> {
    return (await this.rpc.call("ipc", withWindow(this.label, { command, args }))) as T
  }

  async screenshot(selector?: string, options: { frame?: string[] } = {}): Promise<Buffer> {
    const params: Methods["screenshot"]["params"] = {}
    if (selector) params.selector = selector
    if (options.frame) params.frame = options.frame
    const dataUrl = expectString(await this.rpc.call("screenshot", withWindow(this.label, params)), "screenshot result")
    const prefix = "data:image/png;base64,"
    if (!dataUrl.startsWith(prefix)) throw new Error("screenshot result is not a PNG data URL")
    return Buffer.from(dataUrl.slice(prefix.length), "base64")
  }

  /** Start a bounded recording of this native window. macOS only; requires ffmpeg. */
  async startVideo(options: { outputPath: string; fps?: number; maxDurationMs?: number }): Promise<void> {
    await this.rpc.call("video.start", {
      window: this.label,
      output_path: options.outputPath,
      ...(options.fps === undefined ? {} : { fps: options.fps }),
      ...(options.maxDurationMs === undefined ? {} : { max_duration_ms: options.maxDurationMs })
    })
  }

  /** Stop recording; capture and encoder failures reject rather than returning an empty artifact. */
  async stopVideo(): Promise<{ outputPath: string; frames: number; durationMs: number; byteSize: number }> {
    const value = expectRecord(await this.rpc.call("video.stop", { window: this.label }), "video.stop result")
    return {
      outputPath: expectString(value.output_path, "video.output_path"),
      frames: expectNumber(value.frames, "video.frames"),
      durationMs: expectNumber(value.duration_ms, "video.duration_ms"),
      byteSize: expectNumber(value.byte_size, "video.byte_size")
    }
  }

  async videoStatus(): Promise<{ active: boolean; pendingResult: boolean }> {
    const value = expectRecord(await this.rpc.call("video.status", { window: this.label }), "video.status result")
    return {
      active: expectBoolean(value.active, "video.active"),
      pendingResult: expectBoolean(value.pending_result, "video.pending_result")
    }
  }

  /**
   * Capture this window through the native compositor, writing a PNG to
   * `outputPath`. macOS only.
   *
   * Unlike `screenshot`, which renders the DOM inside the page, this records
   * what the window server actually shows — so it sees native chrome, layered
   * content, and anything the DOM renderer cannot reproduce.
   *
   * The operating-system window id is resolved from this window's label, so
   * callers do not have to discover it themselves.
   */
  /**
   * Write a JavaScript heap snapshot of this webview after a full collection:
   * JavaScriptCore's inspector JSON on macOS (`format: "jsc"`), a V8
   * `.heapsnapshot` on Windows (`format: "v8"`). `outputPath` must be absolute.
   */
  async heapSnapshot(outputPath: string): Promise<{ outputPath: string; byteSize: number; format: "jsc" | "v8" }> {
    const value = expectRecord(
      await this.rpc.call("heap.snapshot", { window: this.label, output_path: outputPath }),
      "heap.snapshot result"
    )
    const format = expectString(value.format, "heap.snapshot.format")
    if (format !== "jsc" && format !== "v8") throw new Error(`heap.snapshot.format: unexpected ${format}`)
    return {
      outputPath: expectString(value.output_path, "heap.snapshot.output_path"),
      byteSize: expectNumber(value.byte_size, "heap.snapshot.byte_size"),
      format
    }
  }

  async screenshotNative(options: NativeScreenshotOptions): Promise<NativeScreenshot> {
    // Without a window id the plugin renders this webview through WKWebView
    // `takeSnapshot:` (backend "wkwebview"): exact pixels, scrolled content
    // included, no screen-recording permission. An explicit id captures that
    // on-screen window at the window-server level instead.
    const value = expectRecord(
      await this.rpc.call("screenshot_native", {
        window: this.label,
        ...(options.windowId === undefined ? {} : { window_id: options.windowId }),
        output_path: options.outputPath
      }),
      "screenshot_native result"
    )
    return {
      output_path: expectString(value.output_path, "screenshot_native.output_path"),
      window_id: expectNumber(value.window_id, "screenshot_native.window_id"),
      width: expectNumber(value.width, "screenshot_native.width"),
      height: expectNumber(value.height, "screenshot_native.height"),
      scale_factor: expectNumber(value.scale_factor, "screenshot_native.scale_factor"),
      byte_size: expectNumber(value.byte_size, "screenshot_native.byte_size"),
      backend: expectString(value.backend, "screenshot_native.backend"),
      tcc_denied: expectBoolean(value.tcc_denied, "screenshot_native.tcc_denied")
    }
  }

  /**
   * Scroll the page by wheel.
   *
   * The document sees a real `wheel` event first and may cancel it; the scroll
   * only follows if it does not. Resolves to whether the page cancelled — which
   * is how you tell "the app intercepted my wheel" from "nothing was
   * listening". Use the locator method to scroll a nested scrollport.
   */
  async wheel(deltaX: number, deltaY: number): Promise<boolean> {
    const value = expectRecord(await this.call("wheel", { deltaX, deltaY }), "wheel result")
    return expectBoolean(value.defaultPrevented, "wheel.defaultPrevented")
  }

  /**
   * The page's modal dialogs (`alert`, `confirm`, `prompt`).
   *
   * These block the webview until answered, so the bridge always answers them —
   * dismissing by default, as Playwright does. A test that never touches this
   * namespace still cannot hang on a `confirm()`, and can read back what the
   * app tried to ask.
   */
  readonly dialogs = {
    /** Answer every subsequent dialog with OK. `promptText` fills a `prompt`. */
    accept: async (promptText?: string): Promise<DialogPolicy> => {
      const params: Record<string, JsonValue> = { action: "accept" }
      if (promptText !== undefined) params.promptText = promptText
      return parseDialogPolicy(await this.call("dialog.handle", params))
    },
    /** Answer every subsequent dialog with Cancel. This is the default. */
    dismiss: async (): Promise<DialogPolicy> =>
      parseDialogPolicy(await this.call("dialog.handle", { action: "dismiss" })),
    /** Every dialog the page has opened so far, oldest first. */
    list: async (): Promise<DialogListing> => {
      const value = expectRecord(await this.call("dialog.list"), "dialog.list result")
      if (!Array.isArray(value.dialogs)) throw new Error("dialog.list.dialogs must be an array")
      return {
        dialogs: value.dialogs.map((entry, index) => parseDialogRecord(entry, index)),
        policy: parseDialogPolicy(value.policy)
      }
    },
    /** Forget the recorded dialogs. Leaves the accept/dismiss policy alone. */
    clear: async (): Promise<void> => {
      await this.call("dialog.clear")
    }
  }

  /**
   * The dialog plugin's native dialogs: open, save and message.
   *
   * Nothing can click an operating-system file panel reliably, so a test states
   * the answer in advance and the application receives it where the dialog's
   * result would arrive. Only those three commands are answered; the rest of the
   * application's IPC stays real. The default, `manual`, leaves them to the system.
   *
   * A real dialog also grants file access to the path it returns. An answered one
   * does not, so the path must already be allowed by the application's permissions.
   */
  readonly nativeDialogs = {
    /** Answer every subsequent native dialog affirmatively, with these paths or this button. */
    accept: async (answer: NativeDialogAnswer = {}): Promise<NativeDialogPolicy> => {
      const params: Record<string, JsonValue> = { action: "accept" }
      if (answer.paths !== undefined) params.paths = answer.paths
      if (answer.button !== undefined) params.button = answer.button
      return parseNativeDialogPolicy(await this.call("nativeDialog.handle", params))
    },
    /** Answer every subsequent native dialog as if it were cancelled. */
    dismiss: async (): Promise<NativeDialogPolicy> =>
      parseNativeDialogPolicy(await this.call("nativeDialog.handle", { action: "dismiss" })),
    /** Stop answering: native dialogs appear on screen again. */
    manual: async (): Promise<NativeDialogPolicy> =>
      parseNativeDialogPolicy(await this.call("nativeDialog.handle", { action: "manual" })),
    /** Every native dialog answered so far, oldest first. */
    list: async (): Promise<NativeDialogListing> => {
      const value = expectRecord(await this.call("nativeDialog.list"), "nativeDialog.list result")
      return {
        dialogs: expectArray(value.dialogs, "nativeDialog.list.dialogs") as NativeDialogRecord[],
        policy: parseNativeDialogPolicy(value.policy)
      }
    },
    /** Forget the recorded native dialogs. Leaves the policy alone. */
    clear: async (): Promise<void> => {
      await this.call("nativeDialog.clear")
    }
  }

  /**
   * Shape what the page's own requests receive, without a real backend.
   *
   * Rules are declarative rather than Playwright's per-request callback: the
   * bridge only ever answers requests, so it cannot call back into this process
   * and await a handler while the page sits inside `fetch`. The same constraint
   * shaped `dialogs`.
   *
   * Rules are checked in registration order and the first match wins, so
   * register the narrow ones before a catch-all. Both `fetch` and
   * `XMLHttpRequest` are covered; resources the webview loads itself -- the
   * document, `<img src>`, stylesheets -- are not, since no page script sees
   * them.
   */
  readonly routes = {
    /** Answer matching requests with this response instead of the network. */
    fulfill: async (options: FulfillOptions): Promise<{ id: number }> => {
      const value = expectRecord(
        await this.call("route.add", { ...routeParams(options), action: "fulfill" }),
        "route.add result"
      )
      return { id: expectNumber(value.id, "route.add.id") }
    },
    /** Fail matching requests the way a dropped connection does. */
    abort: async (options: RouteOptions): Promise<{ id: number }> => {
      const value = expectRecord(
        await this.call("route.add", { ...routeParams(options), action: "abort" }),
        "route.add result"
      )
      return { id: expectNumber(value.id, "route.add.id") }
    },
    /** The active rules, their use counts, and every request they answered. */
    list: async (): Promise<RouteListing> => {
      const value = expectRecord(await this.call("route.list"), "route.list result")
      return {
        routes: expectArray(value.routes, "route.list.routes").map((entry, index) => parseRouteRule(entry, index)),
        intercepted: expectArray(value.intercepted, "route.list.intercepted").map((entry, index) =>
          parseInterceptedRequest(entry, index)
        )
      }
    },
    /** Remove every rule and its interception log. */
    clear: async (): Promise<{ removed: number }> => {
      const value = expectRecord(await this.call("route.clear"), "route.clear result")
      return { removed: expectNumber(value.removed, "route.clear.removed") }
    }
  }

  /** This window's operating-system window id, where the platform exposes one. */
  async nativeId(): Promise<number> {
    const listing = await new HasgardApplication(this.rpc).windows()
    const self = listing.find((entry) => entry.label === this.label)
    if (!self) throw new Error(`Window '${this.label}' is no longer open`)
    if (self.nativeId === undefined) {
      throw new Error(`Window '${this.label}' has no native window id on this platform`)
    }
    return self.nativeId
  }

  /**
   * Calls a method of the protocol on this window. Its parameters are checked against the
   * protocol's description before they are sent, as the application checks them on arrival.
   */
  async call<T>(method: string, params?: Record<string, JsonValue>): Promise<T> {
    // The description is read by name at run time; a name it does not have passes to the application.
    return (await this.rpc.call(method as MethodName, withWindow(this.label, params) as never)) as T
  }

  async runExclusive<T>(operation: () => Promise<T>): Promise<T> {
    const lock = lockFor(this.rpc, this.label)
    const previous = lock.tail
    let release!: () => void
    const gate = new Promise<void>((resolve) => {
      release = resolve
    })
    lock.tail = previous.then(() => gate)
    await previous
    try {
      return await operation()
    } finally {
      release()
    }
  }
}

type LocatorQuery = (
  | { kind: "selector"; selector: string }
  | { kind: "role"; role: string; query: RoleQuery }
  | { kind: "query"; by: QueryDimension; value: string; query: TextQuery }
) & { index?: number; filters?: FilterOptions[]; frame?: string[] }

/**
 * The locator factories of a window, scoped to a chain of same-origin iframes.
 *
 * Mirrors the window's own factories rather than wrapping a locator, because a
 * frame is a document to search in, not an element to search under: `#pay`
 * inside the frame is not a descendant of `#pay` outside it.
 */
export class HasgardFrameLocator {
  private readonly windowRef: HasgardWindow
  private readonly frame: string[]

  constructor(window: HasgardWindow, frame: string[]) {
    this.windowRef = window
    this.frame = frame
  }

  /** Descend into a frame nested inside this one. */
  frameLocator(selector: string): HasgardFrameLocator {
    return new HasgardFrameLocator(this.windowRef, [...this.frame, selector])
  }

  /** Watch this frame's own document for changes. */
  watch(options: WatchOptions = {}): Promise<WatchChanges> {
    return this.windowRef.watch(options, [...this.frame])
  }

  /** The forms in this frame's document. */
  forms(selector?: string): Promise<FormsDump> {
    return this.windowRef.forms(selector, [...this.frame])
  }

  /** A PNG of this frame's document, or of one element in it. */
  screenshot(selector?: string): Promise<Buffer> {
    return this.windowRef.screenshot(selector, { frame: [...this.frame] })
  }

  /** What changed in this frame since its last snapshot or diff. */
  diff(options: Omit<DiffOptions, "frame"> = {}): Promise<SnapshotDiff> {
    return this.windowRef.diff({ ...options, frame: [...this.frame] })
  }

  locator(selector: string): HasgardLocator {
    return new HasgardLocator(this.windowRef, { kind: "selector", selector, frame: [...this.frame] })
  }

  getByRole(role: string, query: RoleQuery = {}): HasgardLocator {
    return new HasgardLocator(this.windowRef, { kind: "role", role, query, frame: [...this.frame] })
  }

  getByText(text: string, query: TextQuery = {}): HasgardLocator {
    return this.byDimension("text", text, query)
  }

  getByLabel(text: string, query: TextQuery = {}): HasgardLocator {
    return this.byDimension("label", text, query)
  }

  getByPlaceholder(text: string, query: TextQuery = {}): HasgardLocator {
    return this.byDimension("placeholder", text, query)
  }

  getByAltText(text: string, query: TextQuery = {}): HasgardLocator {
    return this.byDimension("alt", text, query)
  }

  getByTitle(text: string, query: TextQuery = {}): HasgardLocator {
    return this.byDimension("title", text, query)
  }

  getByTestId(testId: string): HasgardLocator {
    return this.byDimension("testid", testId, {})
  }

  /** Snapshot the frame's own document rather than the top one. */
  async snapshot(options: SnapshotOptions = {}): Promise<Snapshot> {
    return this.windowRef.snapshot({ ...options, frame: [...this.frame] })
  }

  private byDimension(by: QueryDimension, value: string, query: TextQuery): HasgardLocator {
    return new HasgardLocator(this.windowRef, { kind: "query", by, value, query, frame: [...this.frame] })
  }
}

export class HasgardLocator {
  readonly window: HasgardWindow
  private readonly query: LocatorQuery

  constructor(window: HasgardWindow, query: LocatorQuery) {
    this.window = window
    this.query = query
  }

  /**
   * Click this element.
   *
   * A right or middle click raises `contextmenu`/`auxclick` and no `click`, and
   * `clickCount: 2` escalates `detail` across the presses before a single
   * `dblclick` -- both matching what the platform does, so a listener bound to
   * the wrong event fails here rather than in front of a user.
   */
  async click(options: ClickOptions = {}): Promise<void> {
    await this.withTarget((target) => this.window.call("click", { ...this.scoped(target), ...clickParams(options) }))
  }

  async fill(value: string): Promise<void> {
    await this.withTarget((target) => this.window.call("fill", { ...this.scoped(target), value }))
  }

  async type(text: string): Promise<void> {
    await this.withTarget((target) => this.window.call("type", { ...this.scoped(target), text }))
  }

  /** Empty the control, firing `input` and `change` as `fill` does. */
  async clear(): Promise<void> {
    await this.fill("")
  }

  /**
   * Select files on an `<input type="file">` without a native file chooser,
   * which an embedded webview gives no way to drive.
   *
   * Strings are read from the test machine's disk; `DropFile` payloads let you
   * supply content that never existed as a file. An empty array deselects.
   */
  async setInputFiles(files: FileInput | FileInput[]): Promise<void> {
    const payloads = await readFileInputs(files)
    await this.withTarget((target) =>
      this.window.call("setInputFiles", {
        ...this.scoped(target),
        files: payloads as unknown as JsonValue
      })
    )
  }

  /**
   * Scroll this element by wheel.
   *
   * The page sees a real `wheel` event first and may cancel it; the scroll only
   * follows if it does not — the same two steps a physical wheel produces.
   * Resolves to whether the page cancelled.
   */
  async wheel(deltaX: number, deltaY: number): Promise<boolean> {
    return this.withTarget(async (target) => {
      const value = expectRecord(
        await this.window.call("wheel", { ...this.scoped(target), deltaX, deltaY }),
        "wheel result"
      )
      return expectBoolean(value.defaultPrevented, "wheel.defaultPrevented")
    })
  }

  /**
   * Select an option by its value or visible label. An array selects exactly
   * that set in a `<select multiple>`; an empty one clears the selection.
   */
  async selectOption(value: string | string[]): Promise<void> {
    const choice: Record<string, JsonValue> = Array.isArray(value) ? { values: value } : { value }
    await this.withTarget((target) => this.window.call("select", { ...this.scoped(target), ...choice }))
  }

  /** Drive the checkbox to checked. A no-op when it is already checked. */
  async check(): Promise<void> {
    await this.withTarget((target) => this.window.call("check", { ...this.scoped(target), checked: true }))
  }

  /** Drive the checkbox to unchecked. A no-op when it is already unchecked. */
  async uncheck(): Promise<void> {
    await this.withTarget((target) => this.window.call("check", { ...this.scoped(target), checked: false }))
  }

  /** Flip the checkbox, whatever its current state. */
  async toggle(): Promise<void> {
    await this.withTarget((target) => this.window.call("check", this.scoped(target)))
  }

  async hover(): Promise<void> {
    await this.withTarget((target) => this.window.call("hover", this.scoped(target)))
  }

  /** Shorthand for `click({ clickCount: 2 })`; other options still apply. */
  async dblclick(options: Omit<ClickOptions, "clickCount"> = {}): Promise<void> {
    await this.click({ ...options, clickCount: 2 })
  }

  async focus(): Promise<void> {
    await this.withTarget((target) => this.window.call("focus", this.scoped(target)))
  }

  async blur(): Promise<void> {
    await this.withTarget((target) => this.window.call("blur", this.scoped(target)))
  }

  /** Scroll this element's own scrollport. */
  async scrollBy(options: ScrollOptions): Promise<void> {
    await this.withTarget((target) =>
      this.window.call("scroll", { ...this.scoped(target), ...(options as unknown as Record<string, JsonValue>) })
    )
  }

  async boundingBox(): Promise<BoundingBox> {
    return this.withTarget(async (target) => {
      const value = expectRecord(await this.window.call("boundingBox", this.scoped(target)), "boundingBox result")
      return {
        x: expectNumber(value.x, "boundingBox.x"),
        y: expectNumber(value.y, "boundingBox.y"),
        width: expectNumber(value.width, "boundingBox.width"),
        height: expectNumber(value.height, "boundingBox.height")
      }
    })
  }

  async isDisabled(): Promise<boolean> {
    return this.withTarget(async (target) => {
      const value = expectRecord(await this.window.call("disabled", this.scoped(target)), "disabled result")
      return expectBoolean(value.disabled, "disabled.disabled")
    })
  }

  async isEnabled(): Promise<boolean> {
    return !(await this.isDisabled())
  }

  async textContent(): Promise<string> {
    return this.withTarget(async (target) =>
      expectString(await this.window.call("text", this.scoped(target)), "text result")
    )
  }

  async inputValue(): Promise<string> {
    return this.withTarget(async (target) =>
      expectString(await this.window.call("value", this.scoped(target)), "value result")
    )
  }

  async innerHTML(): Promise<string> {
    return this.withTarget(async (target) =>
      expectString(await this.window.call("html", this.scoped(target)), "html result")
    )
  }

  async getAttribute(name: string): Promise<string | null> {
    const attributes = await this.attributes()
    return Object.hasOwn(attributes, name) ? attributes[name] : null
  }

  /** Drag this element onto another one in the same window. */
  async dragTo(target: HasgardLocator): Promise<void> {
    if (target.window !== this.window) {
      throw new Error("dragTo requires both locators to belong to the same window")
    }
    await this.window.runExclusive(async () => {
      const source = await this.resolveUnique()
      const destination = await target.resolveUnique()
      // Each end is in its own locator's frame.
      await this.window.call("drag", {
        source: this.scoped(source),
        target: target.scoped(destination)
      })
    })
  }

  /** Drag this element by a pixel offset from its centre. */
  async dragBy(offset: DragOffset): Promise<void> {
    await this.withTarget((target) =>
      this.window.call("drag", { source: this.scoped(target), offset: { x: offset.x, y: offset.y } })
    )
  }

  /** Dispatch a file drop onto this element. `data` is base64-encoded. */
  async dropFiles(files: DropFile[]): Promise<void> {
    await this.withTarget((target) =>
      this.window.call("drop", {
        ...this.scoped(target),
        files: files as unknown as JsonValue
      })
    )
  }

  async attributes(): Promise<Record<string, string>> {
    return this.withTarget(async (target) => {
      const value = expectRecord(await this.window.call("attrs", this.scoped(target)), "attrs result")
      return Object.fromEntries(
        Object.entries(value).map(([name, attr]) => [name, expectString(attr, `attribute ${name}`)])
      )
    })
  }

  async isVisible(): Promise<boolean> {
    return this.window.runExclusive(async () => {
      const target = await this.resolveUnique(true)
      if (target === null) return false
      const value = expectRecord(await this.window.call("visible", this.scoped(target)), "visible result")
      return expectBoolean(value.visible, "visible.visible")
    })
  }

  async isChecked(): Promise<boolean> {
    return this.withTarget(async (target) => {
      const value = expectRecord(await this.window.call("checked", this.scoped(target)), "checked result")
      return expectBoolean(value.checked, "checked.checked")
    })
  }

  async count(): Promise<number> {
    // The `count` op counts selector matches and knows nothing about text, so
    // a filtered locator has to resolve its elements to count them.
    const total =
      this.query.kind === "selector" && !this.query.filters?.length
        ? expectNumber(
            expectRecord(
              await this.window.call("count", { selector: this.query.selector, ...this.frameParams() }),
              "count result"
            ).count,
            "count.count"
          )
        : (await this.resolveAll()).length
    if (this.query.index === undefined) return total
    const position = absoluteIndex(this.query.index, total)
    return position >= 0 && position < total ? 1 : 0
  }

  async waitFor(options: WaitOptions): Promise<void> {
    if (options.state === "visible" || options.state === "hidden") {
      // An element that is not in the document is not visible either: `hidden` is satisfied by its absence.
      const deadline = Date.now() + options.timeoutMs
      for (let attempt = 0; Date.now() <= deadline; attempt++) {
        const visible = (await this.count()) > 0 && (await this.isVisible())
        if (visible === (options.state === "visible")) return
        await sleep(pollDelay(attempt, deadline) || 1)
      }
      throw new Error(`Locator did not become ${options.state} within ${options.timeoutMs}ms`)
    }

    // The bridge's `wait` op knows nothing about ordinals or text, so an
    // indexed or filtered locator has to poll its own count — waiting on the
    // bare selector would resolve as soon as *any* match appeared, even one
    // the index or filter excludes.
    if (this.query.kind === "selector" && this.query.index === undefined && !this.query.filters?.length) {
      await this.window.call("wait", {
        selector: this.query.selector,
        gone: options.state === "detached",
        timeout: options.timeoutMs,
        ...this.frameParams()
      })
      return
    }

    const deadline = Date.now() + options.timeoutMs
    for (let attempt = 0; Date.now() <= deadline; attempt++) {
      const found = (await this.count()) > 0
      if (found === (options.state === "attached")) return
      await sleep(pollDelay(attempt, deadline) || 1)
    }
    throw new Error(`Locator did not become ${options.state} within ${options.timeoutMs}ms`)
  }

  /**
   * Narrow this locator to a single match by position. A negative index counts
   * back from the end, so `last()` stays one round trip.
   */
  nth(index: number): HasgardLocator {
    if (!Number.isInteger(index)) throw new Error("nth requires an integer index")
    return new HasgardLocator(this.window, { ...this.query, index })
  }

  /**
   * Narrow this locator to the elements whose text matches.
   *
   * Filters accumulate, so `filter({hasText}).filter({hasNotText})` applies
   * both. Ordering matters against `nth`: filtering happens first, so
   * `filter({hasText: "x"}).first()` is the first *matching* element, which is
   * the reading that makes `first()` mean what it says.
   */
  filter(options: FilterOptions): HasgardLocator {
    if (options.hasText === undefined && options.hasNotText === undefined) {
      throw new Error("filter requires hasText or hasNotText")
    }
    return new HasgardLocator(this.window, {
      ...this.query,
      filters: [...(this.query.filters ?? []), options]
    })
  }

  first(): HasgardLocator {
    return this.nth(0)
  }

  last(): HasgardLocator {
    return this.nth(-1)
  }

  private resolveUnique(): Promise<HasgardTarget>
  private resolveUnique(allowMissing: true): Promise<HasgardTarget | null>
  private async resolveUnique(allowMissing = false): Promise<HasgardTarget | null> {
    // An unfiltered CSS locator resolves inside the same round trip that acts
    // on it, so the DOM cannot shift in between. A filter needs the elements'
    // text, which only the general path can read — accept the extra trip.
    if (this.query.kind === "selector" && !this.query.filters?.length) {
      return this.query.index === undefined
        ? bySelector(this.query.selector)
        : { selector: this.query.selector, index: this.query.index }
    }
    const elements = await this.resolveAll()
    if (this.query.index !== undefined) {
      const element = elements[absoluteIndex(this.query.index, elements.length)]
      if (!element) {
        if (allowMissing) return null
        throw new Error(`Locator has no element at index ${this.query.index} (${elements.length} matched)`)
      }
      return byRef(element.ref)
    }
    if (elements.length === 0 && allowMissing) return null
    if (elements.length !== 1) {
      throw new Error(`Locator resolved to ${elements.length} elements; expected exactly one`)
    }
    return byRef(elements[0].ref)
  }

  /**
   * Serialize a target together with the frame chain this locator lives in.
   *
   * A ref carries its own document, so the bridge ignores `frame` for one; the
   * chain still travels so that a selector or coordinate target -- which the
   * bridge must resolve itself -- lands in the right document.
   */
  private scoped(target: HasgardTarget): Record<string, JsonValue> {
    return { ...targetParams(target), ...this.frameParams() }
  }

  private frameParams(): Record<string, JsonValue> {
    return this.query.frame ? { frame: [...this.query.frame] } : {}
  }

  private async withTarget<T>(operation: (target: HasgardTarget) => Promise<T>): Promise<T> {
    return this.window.runExclusive(async () => operation(await this.resolveUnique()))
  }

  private async resolveAll(): Promise<SnapshotElement[]> {
    return this.applyFilters(await this.resolveBase())
  }

  private async resolveBase(): Promise<SnapshotElement[]> {
    // A CSS locator reaches here only once a filter has been applied, and the
    // `selector` query dimension is what lets it produce refs like any other.
    if (this.query.kind === "selector") {
      return this.runQuery({ by: "selector", value: this.query.selector })
    }
    if (this.query.kind === "query") {
      const params: Record<string, JsonValue> = { by: this.query.by, value: this.query.value }
      if (this.query.query.exact !== undefined) params.exact = this.query.query.exact
      return this.runQuery(params)
    }
    // Role matching runs in the page, so only the matches travel and the refs
    // and `diff` baseline a full snapshot would reset are left alone.
    const params: Record<string, JsonValue> = { by: "role", value: this.query.role }
    const { name, exact } = this.query.query
    if (name instanceof RegExp) params.name = { source: name.source, flags: name.flags }
    else if (name !== undefined) params.name = name
    if (exact !== undefined) params.exact = exact
    return this.runQuery(params)
  }

  /**
   * Apply each accumulated filter, one round trip per filter.
   *
   * Filters run server-side rather than against a snapshot because the text a
   * filter matches on is not carried in snapshot entries — deliberately, so
   * that every unrelated `snapshot` call stays small.
   */
  private async applyFilters(elements: SnapshotElement[]): Promise<SnapshotElement[]> {
    const filters = this.query.filters ?? []
    let current = elements
    for (const filter of filters) {
      // An empty set cannot survive further narrowing; skip the round trip.
      if (current.length === 0) return current
      const params: Record<string, JsonValue> = { refs: current.map((element) => element.ref) }
      if (filter.hasText !== undefined) params.hasText = filter.hasText
      if (filter.hasNotText !== undefined) params.hasNotText = filter.hasNotText
      if (filter.exact !== undefined) params.exact = filter.exact
      current = this.parseElements(await this.window.call("filter", params), "filter")
    }
    return current
  }

  private async runQuery(params: Record<string, JsonValue>): Promise<SnapshotElement[]> {
    return this.parseElements(await this.window.call("query", { ...params, ...this.frameParams() }), "query")
  }

  private parseElements(raw: unknown, source: string): SnapshotElement[] {
    const value = expectRecord(raw, `${source} result`)
    if (!Array.isArray(value.elements)) throw new Error(`${source}.elements must be an array`)
    return value.elements.map((entry, index) => parseSnapshotElement(entry, index))
  }
}

function parseDialogPolicy(value: unknown): DialogPolicy {
  const record = expectRecord(value, "dialog policy")
  const action = expectString(record.action, "dialog policy.action")
  if (action !== "accept" && action !== "dismiss") {
    throw new Error(`dialog policy.action must be "accept" or "dismiss", got ${action}`)
  }
  return {
    action,
    promptText: record.promptText == null ? null : expectString(record.promptText, "dialog policy.promptText")
  }
}

function parseDialogRecord(value: unknown, index: number): DialogRecord {
  const entry = expectRecord(value, `dialogs[${index}]`)
  const type = expectString(entry.type, `dialogs[${index}].type`)
  if (type !== "alert" && type !== "confirm" && type !== "prompt") {
    throw new Error(`dialogs[${index}].type must be alert, confirm, or prompt, got ${type}`)
  }
  const record: DialogRecord = {
    id: expectNumber(entry.id, `dialogs[${index}].id`),
    timestamp: expectNumber(entry.timestamp, `dialogs[${index}].timestamp`),
    type,
    message: expectString(entry.message, `dialogs[${index}].message`),
    accepted: expectBoolean(entry.accepted, `dialogs[${index}].accepted`)
  }
  if (entry.defaultValue !== undefined) {
    record.defaultValue = expectString(entry.defaultValue, `dialogs[${index}].defaultValue`)
  }
  if (entry.returned !== undefined) record.returned = expectString(entry.returned, `dialogs[${index}].returned`)
  return record
}

function parseSnapshotElement(value: unknown, index: number): SnapshotElement {
  const entry = expectRecord(value, `snapshot.elements[${index}]`)
  const element: SnapshotElement = {
    ref: expectString(entry.ref, `snapshot.elements[${index}].ref`),
    role: expectString(entry.role, `snapshot.elements[${index}].role`),
    depth: expectNumber(entry.depth, `snapshot.elements[${index}].depth`)
  }
  if (entry.name !== undefined) element.name = expectString(entry.name, `snapshot.elements[${index}].name`)
  if (entry.value !== undefined) element.value = expectString(entry.value, `snapshot.elements[${index}].value`)
  if (entry.checked !== undefined) element.checked = expectBoolean(entry.checked, `snapshot.elements[${index}].checked`)
  if (entry.disabled !== undefined)
    element.disabled = expectBoolean(entry.disabled, `snapshot.elements[${index}].disabled`)
  return element
}
