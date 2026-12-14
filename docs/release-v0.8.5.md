# 0.8.5

The plugin follows Tauri 3.0.0-alpha.7, and the runtime it automates is now the application's choice.

- **Runtimes are features.** `wry` sits beside `cef`, and neither is on by default. An application on CEF alone no longer builds `tauri-runtime-wry`, nor the GTK it links on Linux.
- **Tauri 3.0.0-alpha.7.** Requires `tauri-runtime-wry` 3.0.0-alpha.7 and, for CEF, `tauri-runtime-cef` 3.0.0-alpha.8.
- **Start URL on macOS.** Wry reports `tauri://localhost/`, with the trailing slash, as the runtime does from this alpha on.

## Upgrading

- An application on Wry adds the feature: `tauri-plugin-hasgard = { version = "0.8.5", features = ["wry"] }`. With both runtimes: `features = ["cef", "wry"]`.
- Without either feature the plugin has no `init` function to register.

The full list is in `CHANGELOG.md`.
