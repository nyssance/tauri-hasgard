import { readFileSync } from "node:fs"

import { expect, test } from "vitest"

import type * as Wire from "./protocol-methods.js"
import type * as Public from "./types.js"

// `types.ts` is written by hand, with the documentation its readers see. Where it names a
// type the protocol's description also has, the two must be the same type: the compiler
// refuses this file when one gains, loses or retypes a field the other does not.

type Same<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : false
type Fields<T> = { [K in keyof T]: T[K] }
const same = <T extends true>(): T => true as T

same<Same<Wire.BoundingBox, Public.BoundingBox>>()
same<Same<Wire.ConsoleLogEntry, Public.ConsoleLogEntry>>()
same<Same<Wire.Cookie, Public.Cookie>>()
same<Same<Wire.CookieSameSite, Public.CookieSameSite>>()
same<Same<Wire.DialogListing, Public.DialogListing>>()
same<Same<Wire.DialogPolicy, Public.DialogPolicy>>()
same<Same<Wire.DialogRecord, Public.DialogRecord>>()
same<Same<Wire.Download, Public.Download>>()
same<Same<Wire.FormEntry, Public.FormEntry>>()
same<Same<Wire.FormField, Public.FormField>>()
same<Same<Wire.FormsDump, Public.FormsDump>>()
same<Same<Wire.InterceptedRequest, Public.InterceptedRequest>>()
same<Same<Wire.NativeDialogListing, Public.NativeDialogListing>>()
same<Same<Wire.NativeDialogPolicy, Public.NativeDialogPolicy>>()
same<Same<Wire.NativeDialogRecord, Public.NativeDialogRecord>>()
same<Same<Wire.NativeScreenshot, Public.NativeScreenshot>>()
same<Same<Wire.NativeWindowState, Public.NativeWindowState>>()
same<Same<Wire.NetworkRequestEntry, Public.NetworkRequestEntry>>()
same<Same<Wire.RecordedEvent, Public.RecordedEvent>>()
same<Same<Wire.RecorderEntry, Public.RecorderEntry>>()
same<Same<Wire.RouteListing, Public.RouteListing>>()
same<Same<Wire.RouteRule, Public.RouteRule>>()
same<Same<Wire.Snapshot, Public.Snapshot>>()
same<Same<Wire.SnapshotDiff, Public.SnapshotDiff>>()
same<Same<Wire.SnapshotElement, Public.SnapshotElement>>()
same<Same<Wire.StorageEntry, Public.StorageEntry>>()
same<Same<Wire.StorageListing, Public.StorageListing>>()
same<Same<Wire.WatchChanges, Public.WatchChanges>>()
same<Same<Wire.WatchNode, Public.WatchNode>>()
same<Same<Wire.WindowState, Public.WindowState>>()

// The client renames this one's two snake_case fields, and reads the host window's label
// as optional because an application older than the client may not send it.
same<
  Same<
    Fields<Public.WindowInfo>,
    Fields<
      Omit<Wire.WindowInfo, "window_label" | "native_id"> & {
        windowLabel?: Wire.WindowInfo["window_label"]
        nativeId?: NonNullable<Wire.WindowInfo["native_id"]>
      }
    >
  >
>()

const exported = (file: string): string[] =>
  [...readFileSync(new URL(file, import.meta.url), "utf8").matchAll(/^export (?:interface|type) (\w+)/gm)].map(
    (declared) => declared[1]
  )

test("every type the description and the public types both name is compared above", () => {
  const described = new Set(exported("./protocol-methods.ts"))
  const compared = readFileSync(new URL(import.meta.url), "utf8")
  const left = exported("./types.ts").filter((name) => described.has(name) && !compared.includes(`Public.${name}`))
  expect(left).toEqual([])
  expect(same).toBeDefined()
})
