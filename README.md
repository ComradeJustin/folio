# folio

A keyboard-first note-taking environment: plain Markdown and Typst files on
disk, conflict-free editing by any number of writers (editor windows, agents,
other programs, later other devices), with agents as first-class participants.

`folio` is a working name.

## Status

Three milestones are done:

1. **The vault layer**: engine, daemon and command-line client. Several
   writers can change the same note at once without losing anything.
2. **The window**: a GPU-rendered editor with Neovim-style modal editing (and
   a plain, non-modal keymap), working on a live replica of the note.
3. **Notes as a graph**: links between notes and backlinks, search across the
   vault, tabs, a fuzzy picker, and a Space menu of quick actions. Splits are
   not done yet.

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
folio grep "some text"                                     # search every note
folio backlinks today.md                                   # notes that link to it
```

`folio daemon` runs the daemon on its own, without a window. Other commands:
`ls`, `new`, `cat`, `insert`, `replace`, `write`, `mv`, `rm`, `watch`.

## Using the window

**Press Space** (in Normal mode) for a menu of quick actions, each one key
away: find a note, search all notes, backlinks, tabs, and so on. `Space p`
lists every command with the other keys that reach it.

| | |
|---|---|
| Find or create a note | `Space f` or Ctrl-P, type a few letters, Enter |
| Search all notes | `Space s`; Enter opens the match, and `n` goes on to the next |
| Follow a link | Enter or `gd` on `[[Note]]` or `[text](note.md)`; a missing note is created |
| Back / forward | Ctrl-O / Ctrl-I, across notes and across jumps within one |
| Backlinks | `Space b` |
| Tabs | `gt` `gT`, `3gt`, Ctrl-Tab, `Space 1`-`9`; `:q` closes one |

In a picker: type to filter, Up/Down (or Ctrl-N/Ctrl-P, Tab) to choose, Enter
to accept, Esc to leave.

Links are written `[[Note name]]` (found anywhere in the vault, whatever its
case or folder) or as ordinary Markdown `[label](relative/path.md)`.

### Editing keys

The modal keymap follows Neovim.

| | |
|---|---|
| Move | `h j k l`, `w b e ge` (`W B E`), `0 ^ $ g_`, `gg G`, `H M L`, `{ }`, `%`, `f F t T ; ,`, `+ -`, marks (`ma`, `'a`, `` `a ``, `''`), counts |
| Scroll | Ctrl-D/U/F/B, Ctrl-E/Y, `zz zt zb` |
| Insert | `i a I A o O`; Esc, Ctrl-[ or Ctrl-C to leave. Ctrl-W, Ctrl-U, Ctrl-T/D, Ctrl-R *register* |
| Change | `d c y > < gu gU g~` with any motion or object, doubled for lines; `x X D C Y s S r J gJ ~`; `.` repeats |
| Objects | `iw aw`, `ip ap`, quotes and brackets (`ci"`, `da(`) |
| Select | `v`, `V`, then an operator; `o` swaps ends, `gv` reselects |
| Registers | `"a`-`"z`, `"A` appends, `"0` last yank, `"_` discards, `"+` clipboard |
| Undo | `u`, Ctrl-R. Undoes only your own edits, never another writer's |
| Search | `/` and `?` with live preview and highlighting, `n N`, `*` `#`, `:noh` |
| Commands | `:s/a/b/g` with ranges (`%`, `1,5`, `'<,'>`), `:d`, `:e`, `:w`, `:q`, `:qa`, `:<line>` |

Where it differs from Neovim on purpose:

- Space opens the quick-action menu instead of moving right.
- Enter on a link follows it.
- Yanks and deletes go to the system clipboard, and `p` pastes from it.
- Searches ignore case unless the pattern has an uppercase letter
  (`smartcase`); `\c` and `\C` force it either way.

Not there yet: block selection (Ctrl-V), macros, Replace mode, `gj`/`gk` on
wrapped lines (they move by whole lines), and counts on insert commands.

`folio-gui --plain` types directly instead of using modes: Ctrl-Z / Ctrl-Y to
undo and redo, Ctrl-F to search in the note, Ctrl-P to find a note, Ctrl-Space
for the menu, Ctrl-S to write to disk, Ctrl-W to close a tab.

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
- **Links are resolved when asked, not stored resolved.** A link is kept as
  written and looked up against the notes that exist at that moment, so moving
  or renaming a note never leaves a stale entry. The link index is rebuilt from
  the note files when a vault is opened.
- **Search reads the files.** No search index to keep in step; the daemon
  scans the notes on another thread so edits keep flowing.

### Crates

| Crate | Role |
|---|---|
| `folio-core` | The vault engine: note CRDTs, file projection, reconciling disk changes, crash recovery, links, search. No async, no networking. |
| `folio-ipc` | Wire protocol (length-prefixed MessagePack), local-socket transport, async client with live replicas. |
| `folio-daemon` | The single thread that owns the vault, the socket server, the filesystem watcher. |
| `folio-editor` | The editor core: modes, motions, operators, search, undo, on a note replica. No UI, so it is tested by feeding it keystrokes. |
| `folio-app` | The application without a screen: tabs, the picker, the Space menu, following links, going back. Also tested by keystrokes, against a real daemon. |
| `folio-gui` | The window: winit, wgpu and glyphon. Lays out what `folio-app` describes, draws it, turns input into key presses. |
| `folio-cli` | The `folio` binary: runs the daemon and acts as a client. |

A terminal frontend would replace only `folio-gui`.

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

**Editor and window**

- No splits: one note is visible at a time.
- The plain keymap has no selection yet, and the mouse cannot drag-select.
- Links to headings (`[[Note#Heading]]`) open the note, not the heading.
- Renaming a note does not rewrite `[label](path.md)` links that point at it
  (`[[name]]` links keep working if only the folder changed).

**Rendering**

- One bundled face (Hack, regular weight), so no bold or italic. Characters it
  lacks fall back to system fonts.
- Markdown is only styled line by line: headings, lists, quotes, code fences,
  links.
- One dark theme.

**Vault**

- Search is literal text, one hit per line, and reads every file each time.
  Fine for thousands of notes; a real index comes later.
- Backlinks and search see a note's text as of its last write to disk, which
  is at most a moment behind (asking for them forces a write first).
- Every client session is a new replica id, so a note's version vector grows
  over time. Needs a reuse or compaction scheme before heavy use.
- Open notes stay in memory, and startup reads every note file to check it.
- Clients do not reconnect if the daemon restarts.
- Other writers' cursors are not shown.

## Roadmap

1. **Done** - vault engine, daemon, CLI.
2. **Done** - window and modal editor.
3. **Done, except splits** - links and backlinks, search across notes, tabs,
   picker, Space menu.
4. **Typst.** Inline math and block previews rendered by the embedded Typst
   compiler; LaTeX math converted to Typst; `.typ` notes as full documents.
   Proper Markdown parsing (inline styles) goes with this.
5. **Code blocks.** Run through Jupyter kernels, or a plain command where no
   kernel exists; static output inline, interactive output in a webview.
   This starts with a spike that is still open: embedding a webview inside the
   GPU window on Linux (X11 and Wayland).
6. **Agents.** Embedded terminal pane; the vault as an MCP server; an agent
   panel over the Agent Client Protocol; per-writer undo ("revert what that
   agent just did").
7. **Sync.** Self-hosted relay speaking the same update protocol, device
   pairing, encryption.
8. **Terminal frontend.** Same daemon, editor core and application layer,
   graphics degrading from kitty to sixel to half-blocks.

## Development

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
```

To check rendering without opening a window, draw one frame to a PNG, after
typing some keys if you like:

```sh
folio-gui --screenshot out.png --keys "3jvee" some-note.md
folio-gui --screenshot out.png --live --keys "<Space>" vault/some-note.md
```

The first works on a copy of the note in memory. `--live` opens the real vault
session, so tabs, pickers and the menu can be drawn, and the keys are really
typed into the vault: use a scratch vault.

If a build dies with no error message, the machine ran out of memory compiling
dependencies in parallel; add `-j 3`.
