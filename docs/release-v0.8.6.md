# 0.8.6

Every method of the protocol now has one description, and the plugin and every client hold requests to it.

- **Undeclared parameters are rejected.** A request with a parameter its method does not declare, or one of the wrong type, is answered with `-32602`. Such parameters used to be dropped and the call answered as if they had been honoured. The CLI, the MCP server and the Playwright client refuse the same request before sending it.
- **One description.** `protocol/methods.json` lists every method with its parameters, their types, which are required, and its result. The checks, the Playwright call types and the new [method reference](https://github.com/nyssance/tauri-hasgard/blob/main/docs/methods.md) come from it.
- **`windows.list` while a window closes.** It no longer fails with `-32603`; a window that closed between being enumerated and being read is left out.

## Upgrading

- Plugin, CLI, MCP server and Playwright package go to 0.8.6 together.
- A client that sent parameters a method never read must drop them. The error names the parameter.
- CLI: `--window` on `windows`, `clipboard` and `event listen`, `unlisten`, `list` and `clear` is refused; these act on the application.
- Playwright: `HasgardRpcClient.call` takes only the parameters its method declares. Use `send` for a request the description does not cover.

The full list is in `CHANGELOG.md`.
