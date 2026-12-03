# folio

Folio is a notebook for Markdown and Typst. You operate it primarily with the keyboard. You can edit the same vault in a window, in a terminal, or through an agent. Folio renders math and runs code blocks. Folio also merges the edits that go through its local daemon.

![A Markdown note with math, tasks, and code output](docs/note.png)

## Open a vault

```sh
folio open ~/notes
folio tui ~/notes
```

You can also start `folio-gui` or `folio-tui` directly. Without arguments, each program opens the last vault or shows a folder picker. To open a note, give the path of that note as an argument. Each frontend starts the local daemon if this is necessary.

To see the commands, press **Space** in Normal mode. To find or create a note, press **Space f**. To search the vault, press **Space s**. To open the settings, press **Space ,**. To see the command list, press **Space p**. **Space a a** opens the agent panel.

Each frontend also accepts `--plain`. With this option, you edit without modes.

## Install

On Windows, run `.\install.ps1` from a checkout. The script builds the programs and adds them to your PATH. It also makes a Start menu entry. To remove the installation, run `.\install.ps1 -Remove`.

With Nix on x86-64 Linux, `nix build` makes all three programs. `nix run` opens the window.

For a source build, install a recent stable Rust toolchain. Linux also needs pkg-config, the OpenSSL development files, GTK 3, and WebKitGTK 4.1. On X11, also install the libxkbcommon-x11 runtime. Windows uses WebView2. macOS uses the system WebKit. It is not certain that the macOS build works.

```sh
cargo build --release
target/release/folio-gui
target/release/folio-tui
```

## Vault files and backups

Notes are ordinary `.md`, `.markdown`, or `.typ` files. The daemon gives an ID to each note. The daemon merges the edits from clients with a Loro text CRDT. It also finds the edits that a program makes directly on the disk. If an external program saves an old copy, the old copy can replace newer text.

Back up the full vault, and include **`.folio/`**. You can open the saved note files again without the hidden directory. The hidden directory holds the history, the note IDs, the trash, the agent conversations, the vault settings, the plugins, and the relay key. Keep the backups of this directory private.

## Scripting and agents

When a vault is open, run `folio ls`, `folio grep "search text"`, or `folio append note.md "text"` from inside the vault. For scripts without a frontend, run `folio daemon`. For an MCP client, add `folio --vault /path/to/notes mcp` as a stdio server. This command connects to the daemon or starts a daemon. For editor keys, code execution, and agent configuration, refer to [the user guide](docs/guide.md). To pair devices, refer to [sync](docs/sync.md).

## Development

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
```

CI runs the formatter, Clippy and the workspace tests on Linux and Windows. You can also start a macOS run of the workflow manually.

The GUI can render a frame without a window. The TUI can render a frame without a terminal. Refer to the [frame capture examples](docs/guide.md#frame-capture). If the computer has little memory, decrease the parallelism of Cargo with `-j`.

## License

The license of folio is MIT or Apache-2.0. You can select one of the two.
