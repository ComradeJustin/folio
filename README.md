# folio

A keyboard-first notebook for Markdown and Typst. Edit the same vault in a window, a terminal, or through an agent. Folio renders math, runs code blocks, and merges edits made through its local daemon.

![A Markdown note with math, tasks, and code output](docs/note.png)

## Open a vault

```sh
folio open ~/notes
folio tui ~/notes
```

You can also launch `folio-gui` or `folio-tui` directly. With no arguments, either opens the last vault or offers a folder picker. Pass a note path to open that note. Both frontends start the local daemon if needed.

Press **Space** in Normal mode to see the commands. Use **Space f** to find or create a note, **Space s** to search across the vault, **Space ,** for settings, and **Space p** for the command list. **Space a a** opens the agent panel. Both frontends also support `--plain` for modeless editing.

## Install

On Windows, run `.\install.ps1` from a checkout. It builds the programs, adds them to your PATH, and creates a Start menu entry. Use `.\install.ps1 -Remove` to uninstall.

With Nix on x86-64 Linux, `nix build` produces all three programs and `nix run` opens the window. For a source build, install a recent stable Rust toolchain. Linux also needs pkg-config, the OpenSSL development files, GTK 3, and WebKitGTK 4.1. On X11, install the libxkbcommon-x11 runtime as well. Windows uses WebView2 and macOS uses the system WebKit. The macOS build is unverified.

```sh
cargo build --release
target/release/folio-gui
target/release/folio-tui
```

## Vault files and backups

Notes are ordinary `.md`, `.markdown`, or `.typ` files. The daemon assigns each note an ID and merges client edits using a Loro text CRDT. It also watches for edits made directly on disk. An external program saving an old copy can revert newer text.

Back up the entire vault, including **`.folio/`**. Saved note files can be reopened on their own. History, note IDs, trash, agent conversations, vault settings, plugins, and the relay key are stored in the hidden directory. Keep its backups private.

## Scripting and agents

With a vault open, run `folio ls`, `folio grep "search text"`, or `folio append note.md "text"` from inside it. For headless scripting run `folio daemon`. For an MCP client, configure `folio --vault /path/to/notes mcp` as a stdio server. It connects to the daemon or starts one. See [the user guide](docs/guide.md) for editor keys, code execution, and agent configuration, and [sync](docs/sync.md) to pair devices.

## Development

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
```

CI runs formatting, Clippy and the workspace tests on Linux and Windows. The workflow also supports a manual macOS run.

The GUI and TUI can render a frame headlessly. See the [frame capture examples](docs/guide.md#frame-capture). On memory-constrained machines, lower Cargo’s parallelism with `-j`.

## License

MIT or Apache-2.0, at your option.
