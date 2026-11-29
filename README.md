# folio

A keyboard-first note-taking environment: plain Markdown and Typst files on
disk, conflict-free editing by any number of writers (editor windows, agents,
other programs, later other devices), with agents as first-class participants.

`folio` is a working name.

## Status

Two milestones are done:

1. **The vault layer**: engine, daemon and command-line client. Several
   writers can change the same note at once without losing anything.
2. **The window**: a GPU-rendered editor with Vim-style modal editing (and a
   plain, non-modal keymap), working on a live replica of the note.

Built and tested on Windows only. Everything type-checks for Linux
(`cargo check --target x86_64-unknown-linux-gnu`) but has not been run there.

## Try it

```sh
cargo build
folio init ~/notes             # turn a directory into a vault
folio-gui ~/notes/today.md     # open (or create) a note in the window
```

The window runs the vault's daemon itself if none is running, so that is all
you need. While it is open, change the same note from anywhere else and the
change appears in the window, merged:

```sh
folio --as claude append today.md "- added by an agent"   # through the daemon
echo "- added by another program" >> ~/notes/today.md      # straight to the file
folio log today.md                                         # who changed what
```

`folio daemon` runs the daemon on its own, without a window. Other commands:
`ls`, `new`, `cat`, `insert`, `replace`, `write`, `mv`, `rm`, `watch`.

### Keys

The default keymap is modal. `folio-gui --plain` types directly instead, with
Ctrl-Z / Ctrl-Y to undo and redo, Ctrl-S to write to disk, Ctrl-Q to quit.

| | |
|---|---|
| Move | `h j k l`, `w b e` (`W B E`), `0 ^ $`, `gg G`, `{ }`, `f F t T`, counts, Ctrl-D/U/F/B |
| Insert | `i a I A o O`, then Esc |
| Change | `d c y` with any motion or object, doubled for lines (`dd`), `x X D C s S r J`, `>` `<` |
| Objects | `iw aw`, `ip ap`, quotes and brackets (`ci"`, `da(`) |
| Select | `v`, `V`, then an operator; `o` swaps ends |
| Paste | `p P` (shares the system clipboard) |
| Undo | `u`, Ctrl-R. Undoes only your own edits, never another writer's |
| Search | `/text`, `n N` |
| Commands | `:e <note>`, `:w`, `:q`, `:<line>` |

Mouse: click to place the cursor, wheel to scroll.

## How it works

```
 folio-gui ─────┐
 folio CLI ─────┤  each holds its own replica of the notes it has open
 agent bridge ──┘
        │  update blobs over a local socket (named pipe on Windows)
        ▼
   ┌──────────┐     projects text to      ┌──────────────┐
   │  daemon  │ ────────────────────────▶ │  note files  │ ◀── any other program
   │ (1/vault)│ ◀──────────────────────── │  .md / .typ  │
   └──────────┘   diffs outside edits in  └──────────────┘
        │
        ▼
    .folio/   sidecar: CRDT history, id↔path map, trash
```

- **Every note is a text CRDT** ([Loro](https://loro.dev)). Replicas exchange
  update blobs; applying them in any order, any number of times, gives the same
  text. Nobody takes a lock and nobody has to "win".
- **A note's identity is not its path.** Renaming or moving a note, in the app
  or with `mv`, keeps its history and keeps clients attached.
- **The file is a projection of the CRDT.** The daemon writes it; when
  something else writes it, the daemon diffs the new content against the
  version it last put there and merges that diff as a concurrent edit.
- **The sidecar is disposable.** Delete `.folio` and you lose history, never
  content.
- **One daemon owns a vault** (enforced by a lock file). More windows, more
  agents and, later, other devices are all just more replicas, so they are one
  problem solved once.
- **The editor owns its replica.** Updates from other writers are queued and
  merged between keystrokes, never during one, so the text on screen and the
  text being edited are always the same text. The cursor is anchored to the
  characters around it and stays put when others edit elsewhere.

### Crates

| Crate | Role |
|---|---|
| `folio-core` | The vault engine: note CRDTs, file projection, reconciling disk changes, crash recovery. No async, no networking. |
| `folio-ipc` | Wire protocol (length-prefixed MessagePack), local-socket transport, async client with live replicas. |
| `folio-daemon` | The single thread that owns the vault, the socket server, the filesystem watcher. |
| `folio-editor` | The editor core: modes, motions, operators, undo, on a note replica. No UI, so it is tested by feeding it keystrokes. |
| `folio-gui` | The window: winit, wgpu and glyphon. Lays out text, draws it, turns input into key presses for the editor. |
| `folio-cli` | The `folio` binary: runs the daemon and acts as a client. |

## Known limits

**Merging**

- A program that overwrites a file from stale content still wins over what it
  did not read. If the daemon wrote version 2 after a program read version 1,
  and the program then saves, version 2's changes are reverted. The daemon
  narrows this window (it re-reads a file before overwriting it and waits for
  writes to settle) but cannot close it; clients that go through the daemon do
  not have the problem.
- A CRDT guarantees nothing is lost and replicas agree. It does not guarantee
  the result reads well when two writers edit the same spot at once.

**Editor**

- One note per window; no tabs or splits yet.
- No `.` repeat, named registers, marks or macros. Search is literal text, and
  matches are not highlighted.
- The plain keymap has no selection yet.
- Mouse: no drag selection.

**Rendering**

- One bundled face (Hack, regular weight), so no bold or italic. Characters it
  lacks fall back to system fonts.
- Markdown is only styled line by line: headings, lists, quotes, code fences.
- No dark/light switch; one dark theme.

**Vault**

- Every client session is a new replica id, so a note's version vector grows
  over time. Needs a reuse or compaction scheme before heavy use.
- Open notes stay in memory, and startup reads every note file to check it.
  Fine for thousands of notes; needs an mtime shortcut beyond that.
- Clients do not reconnect if the daemon restarts.
- Other writers' cursors are not shown.

## Roadmap

1. **Done** - vault engine, daemon, CLI.
2. **Done** - window and modal editor.
3. **Notes as a graph.** Markdown parsing, links and backlinks, search across
   notes, tabs and splits, command palette, note picker.
4. **Typst.** Inline math and block previews rendered by the embedded Typst
   compiler; LaTeX math converted to Typst; `.typ` notes as full documents.
5. **Code blocks.** Run through Jupyter kernels, or a plain command where no
   kernel exists; static output inline, interactive output in a webview.
   This starts with a spike that is still open: embedding a webview inside the
   GPU window on Linux (X11 and Wayland).
6. **Agents.** Embedded terminal pane; the vault as an MCP server; an agent
   panel over the Agent Client Protocol; per-writer undo ("revert what that
   agent just did").
7. **Sync.** Self-hosted relay speaking the same update protocol, device
   pairing, encryption.
8. **Terminal frontend.** Same daemon and editor core, graphics degrading from
   kitty to sixel to half-blocks.

## Development

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
```

To check rendering without opening a window, draw one frame to a PNG, after
typing some keys if you like:

```sh
folio-gui --screenshot out.png --keys "3jvee" some-note.md
```

If a build dies with no error message, the machine ran out of memory compiling
dependencies in parallel; add `-j 3`.
