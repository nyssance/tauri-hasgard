import { resolve } from "node:path"

import { defineConfig } from "@playwright/test"

// The workers inherit this: their clients check each answer against the protocol's description.
process.env.TAURI_HASGARD_CHECK_RESULTS = resolve(import.meta.dirname, "protocol-mismatches.txt")

export default defineConfig({
  testDir: "./tests",
  globalSetup: "./protocol-results.ts",
  timeout: 120_000,
  expect: { timeout: 5_000 },
  fullyParallel: false,
  maxFailures: 3,
  workers: 1,
  reporter: [["list"], ["html", { open: "never" }]]
})
