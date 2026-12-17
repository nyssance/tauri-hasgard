import { existsSync, readFileSync, rmSync } from "node:fs"

/**
 * Every answer the application gives during the run is held to the protocol's description
 * by the client. The mismatches are collected rather than thrown, so one run names them all.
 */
export default function protocolResults(): () => void {
  const collected = process.env.TAURI_HASGARD_CHECK_RESULTS
  if (!collected) throw new Error("The configuration must name the file that collects protocol mismatches")
  rmSync(collected, { force: true })
  return () => {
    if (!existsSync(collected)) return
    const mismatches = [...new Set(readFileSync(collected, "utf8").trim().split("\n"))]
    throw new Error(`Answers that do not match protocol/methods.json:\n${mismatches.join("\n")}`)
  }
}
