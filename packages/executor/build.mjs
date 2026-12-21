import { copyFileSync, mkdirSync } from "node:fs"
import { resolve } from "node:path"
import { fileURLToPath } from "node:url"

const target =
  process.platform === "darwin" && process.arch === "arm64"
    ? "aarch64-apple-darwin"
    : process.platform === "win32" && process.arch === "x64"
      ? "x86_64-pc-windows-msvc"
      : null
if (!target) throw Error("Executor builds support macOS ARM64 and Windows x64")
const root = fileURLToPath(new URL("../../", import.meta.url))
const suffix = process.platform === "win32" ? ".exe" : ""
const output = resolve(root, `target/hasgard-playwright${suffix}`)
mkdirSync(resolve(root, "target"), { recursive: true })
const source = (path) => fileURLToPath(new URL(path, import.meta.url))
// Bun.build throws when a build fails.
const { outputs } = await Bun.build({ entrypoints: [source("src/host-worker.mjs")], target: "bun", minify: true })
await Bun.write(resolve(root, "crates/tauri-plugin-hasgard/js/playwright-worker.mjs"), outputs[0])
await Bun.build({ entrypoints: [source("src/worker.mjs")], compile: { outfile: output } })
copyFileSync(output, resolve(root, `target/hasgard-playwright-${target}${suffix}`))
