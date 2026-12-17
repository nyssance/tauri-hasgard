import { existsSync, readFileSync, rmSync } from "node:fs"
import { resolve } from "node:path"

const lines = (path: string): string[] =>
  existsSync(path) ? [...new Set(readFileSync(path, "utf8").trim().split("\n"))].filter(Boolean) : []

/** Methods this run cannot have answered on this platform, each with the reason. */
const UNANSWERED: Record<string, string> =
  process.platform === "win32"
    ? {
        press: "WebView2 does not expose the native input path the key tests use",
        screenshot_native: "native capture is macOS-only",
        "video.start": "native compositor recording is macOS-only",
        "video.stop": "native compositor recording is macOS-only",
        "video.status": "native compositor recording is macOS-only"
      }
    : {}

/** The last test of the run closes a window; without it the run stopped early or ran a part. */
const ranToTheEnd = (answered: Set<string>): boolean => answered.has("window.close")

/**
 * Every answer the application gives during the run is held to the protocol's description
 * by the client. The mismatches are collected rather than thrown, so one run names them all.
 * A method that was never answered was held to nothing, so a whole run must answer each one.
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
    const unexplained = never.filter((method) => !(method in UNANSWERED))
    const mismatches = lines(collected)
    if (mismatches.length > 0) {
      throw new Error(`Answers that do not match protocol/methods.json:\n${mismatches.join("\n")}`)
    }
    // A run cut short by a failing test has not called everything; that failure is the one to read.
    if (unexplained.length > 0 && process.env.HASGARD_NATIVE_STRESS !== "1" && ranToTheEnd(answered)) {
      throw new Error(`Methods of protocol/methods.json this run never had answered: ${unexplained.join(" ")}`)
    }
  }
}
