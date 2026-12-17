import { existsSync, readFileSync, rmSync } from "node:fs"
import { resolve } from "node:path"

const lines = (path: string): string[] =>
  existsSync(path) ? [...new Set(readFileSync(path, "utf8").trim().split("\n"))].filter(Boolean) : []

/**
 * Every answer the application gives during the run is held to the protocol's description
 * by the client. The mismatches are collected rather than thrown, so one run names them all.
 */
export default function protocolResults(): () => void {
  const collected = process.env.TAURI_HASGARD_CHECK_RESULTS
  if (!collected) throw new Error("The configuration must name the file that collects protocol mismatches")
  rmSync(collected, { force: true })
  rmSync(`${collected}.answered`, { force: true })
  return () => {
    const description = JSON.parse(
      readFileSync(resolve(import.meta.dirname, "../../../protocol/methods.json"), "utf8")
    ) as { methods: Record<string, unknown> }
    const answered = new Set(lines(`${collected}.answered`))
    const never = Object.keys(description.methods).filter((method) => !answered.has(method))
    console.log(`PROTOCOL-NEVER-ANSWERED ${never.join(" ")}`)
    const mismatches = lines(collected)
    if (mismatches.length > 0) {
      throw new Error(`Answers that do not match protocol/methods.json:\n${mismatches.join("\n")}`)
    }
  }
}
