# folio

A keyboard-first note-taking environment: plain Markdown and Typst files on
disk, conflict-free editing by any number of writers (editor windows, agents,
other programs, later other devices), with agents as first-class participants.

`folio` is a working name.

## Status

Milestone 1 is done: the vault engine, the daemon and a command-line client.
There is no editor window yet. What exists is the layer everything else will
sit on, and the part that is hardest to retrofit: several writers changing the
same note at once without losing anything.

Built and tested on Windows. It type-checks for Linux
(`cargo check --target x86_64-unknown-linux-gnu`) but has not been run there.

## Try it

```sh
cargo build
folio init ~/notes            # turn a directory into a vault
folio --vault ~/notes daemon  # run the daemon (foreground, Ctrl-C to stop)
```

In another terminal, from inside the vault:

```sh
folio new ideas/first.md "# First"
folio append ideas/first.md "- a list item"
folio --as claude replace ideas/first.md "First" "Second"   # --as names the writer
folio cat ideas/first.md
folio watch ideas/first.md    # reprints the note whenever anyone changes it
folio log ideas/first.md      # who changed it, and when
folio ls | mv | rm | insert | write
```

While the daemon runs, edit the same file with any other program. The change
is merged in, not overwritten, and `watch` shows it.

## How it works

```
 editor window ─┐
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

### Crates

| Crate | Role |
|---|---|
| `folio-core` | The vault engine: note CRDTs, file projection, reconciling disk changes, crash recovery. No async, no networking. |
| `folio-ipc` | Wire protocol (length-prefixed MessagePack), local-socket transport, async client with live replicas. |
| `folio-daemon` | The single thread that owns the vault, the socket server, the filesystem watcher. |
| `folio-cli` | The `folio` binary: runs the daemon and acts as a client. |

## Known limits

- **A program that overwrites a file from stale content still wins over what it
  did not read.** If the daemon wrote version 2 after a program read version 1,
  and the program then saves, version 2's changes are reverted. The daemon
  narrows this window (it re-reads a file before overwriting it and waits for
  writes to settle) but cannot close it; clients that go through the daemon do
  not have the problem.
- A CRDT guarantees nothing is lost and replicas agree. It does not guarantee
  the result reads well when two writers edit the same sentence.
- Every client session is a new replica id, so a note's version vector grows
  over time. Needs a reuse or compaction scheme before heavy use.
- Open notes stay in memory, and startup reads every note file to check it.
  Fine for thousands of notes; needs an mtime shortcut beyond that.
- Clients do not reconnect if the daemon restarts.
- No cursors or presence yet.

## Roadmap

1. **Done** - vault engine, daemon, CLI.
2. **Window and editor.** GPU-rendered window with bundled fonts, modal editing
   on a rope, backed by a live replica. First, a spike on the riskiest piece:
   embedding a webview inside that window on Linux (X11 and Wayland) for
   interactive output.
3. **Notes as a graph.** Markdown parsing, links and backlinks, search, tabs
   and splits, command palette.
4. **Typst.** Inline math and block previews rendered by the embedded Typst
   compiler; LaTeX math converted to Typst; `.typ` notes as full documents.
5. **Code blocks.** Run through Jupyter kernels, or a plain command where no
   kernel exists; static output inline, interactive output in the webview.
6. **Agents.** Embedded terminal pane; the vault as an MCP server; an agent
   panel over the Agent Client Protocol; per-writer undo ("revert what that
   agent just did").
7. **Sync.** Self-hosted relay speaking the same update protocol, device
   pairing, encryption.
8. **Terminal frontend.** Same daemon, graphics degrading from kitty to sixel
   to half-blocks.

## Development

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
```

If a build dies with no error message, the machine ran out of memory compiling
dependencies in parallel; add `-j 3`.
