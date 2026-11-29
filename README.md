# folio

A keyboard-first note-taking environment: plain Markdown and Typst files on
disk, conflict-free editing by any number of writers (editor windows, agents,
other programs, later other devices), with agents as first-class participants.

`folio` is a working name.

## Status

Five milestones are done:

1. **The vault layer**: engine, daemon and command-line client. Several
   writers can change the same note at once without losing anything.
2. **The window**: a GPU-rendered editor with Neovim-style modal editing (and
   a plain, non-modal keymap), working on a live replica of the note.
3. **Notes as a graph**: links between notes and backlinks, search across the
   vault, tabs, a fuzzy picker, and a Space menu of quick actions. Splits are
   not done yet.
4. **A notebook, not just an editor**: Markdown shown rendered while you
   write, labels on notes, a side panel, lists and checkboxes that look after
   themselves, today's note and quick capture.
5. **Typst**: math in notes typeset in place (written as LaTeX or as Typst),
   blocks of Typst in a note, and `.typ` notes with their pages beside them,
   all by the Typst compiler built in.

Built and tested on Windows only, and not yet run on Linux. The vault, the
daemon, the editor, the application layer and the command line type-check for
Linux from here (`cargo check --target x86_64-unknown-linux-gnu`). The window
and the typesetting crate no longer can be checked that way: the Typst
compiler depends on a crate with assembly in it (`psm`), which needs a C
compiler for Linux that a Windows machine does not have. Nothing in them is
written for one platform, but until they are built on Linux that is untested.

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
folio labels                                               # every label, with counts
folio labels project                                       # notes with that label
```

`folio daemon` runs the daemon on its own, without a window. Other commands:
`ls`, `new`, `cat`, `insert`, `replace`, `write`, `mv`, `rm`, `watch`.

## Using the window

**Press Space** (in Normal mode) for a menu of quick actions, each one key
away: find a note, search all notes, labels, today's note, and so on.
`Space p` lists every command with the other keys that reach it.

| | |
|---|---|
| Find or create a note | `Space f` or Ctrl-P, type a few letters, Enter |
| Search all notes | `Space s`; Enter opens the match, and `n` goes on to the next |
| Go to a heading | `Space h` |
| Labels on this note | `Space t`; Enter puts one on or takes it off, typing a new name makes it |
| Today's note | `Space d` opens `daily/YYYY-MM-DD.md` for today, making it if need be |
| Capture a thought | `Space c`, type, Enter: added to `inbox.md` without leaving where you are |
| Tick a checkbox | `Space x`, or click it; on a line with no box it adds one |
| Side panel | `Space e`: outline, labels, what links here, every note. Click to go there |
| Rendered or source | `Space m` |
| Typst preview | `Space v` shows or hides the pages beside a `.typ` note |
| Follow a link | Enter or `gd` on `[[Note]]` or `[text](note.md)`; a missing note is created |
| Back / forward | Ctrl-O / Ctrl-I, across notes and across jumps within one |
| Backlinks | `Space b` |
| Tabs | `gt` `gT`, `3gt`, Ctrl-Tab, `Space 1`-`9`; `:q` closes one |

In a picker: type to filter, Up/Down (or Ctrl-N/Ctrl-P, Tab) to choose, Enter
to accept, Esc to leave.

Links are written `[[Note name]]` (found anywhere in the vault, whatever its
case or folder) or as ordinary Markdown `[label](relative/path.md)`.

### What the window does for you

**Markdown is shown rendered.** Headings are larger, `**bold**` is bold,
links show only their text, tasks have boxes to tick, code and quotations are
set apart, and the markup characters are out of sight. The line the cursor is
on (or the lines of a selection) is shown exactly as written, so what you edit
is always the real text. Nothing about the file changes; `Space m` shows the
whole note as source.

**Labels** are kept in the note's front matter, where other tools read them
too, and shown as coloured chips at the top:

```markdown
---
tags: [project, rust]
---
```

A `#label` written anywhere in the text counts as well. A label always has the
same colour.

**Lists continue themselves.** Enter in a list item starts the next one, with
a fresh checkbox if it was a task and the next number if it was numbered;
Enter on an empty item ends the list. Tab and Shift-Tab indent and outdent an
item, `o` and `O` open new items, and numbered lists renumber as they change.

**Math is typeset where you wrote it.** `$...$` within a line, and `$$...$$`
on a line or around several, are shown as mathematics, set on the baseline of
the text around them:

```markdown
The area under $e^{-x^2}$ is $\sqrt{\pi}$.

$$
\int_{-\infty}^{\infty} e^{-x^2}\,dx = \sqrt{\pi}
$$
```

Math is read as LaTeX, as it is in Markdown everywhere else, so notes stay
readable by other tools. A note whose front matter says `math: typst` has its
math read as Typst instead (`$sum_(i=1)^n i$`). While the cursor is in a piece
of math you see it as written, with its typeset form floating beside it and
following what you type; if it cannot be typeset, the reason is there instead.
A dollar sign followed by a space, or closed before a digit, is money, not
math.

**A block of Typst** in a note is typeset in place too, to the width of the
text. That gives a note tables, figures and anything else Typst can draw:

````markdown
```typst
#table(columns: 3, [*n*], [*n²*], [*n³*], [2], [4], [8])
```
````

**A `.typ` note is a document.** Its source is on the left and its pages on
the right, typeset again as you type. The pages follow the cursor, with a mark
beside the line you are on; the mouse wheel scrolls them. An error is reported
under the pages with its line, and the last good pages stay up meanwhile.
Files it includes or imports are found in the vault, relative to the note.
Packages (`@preview/...`) work if the Typst command line has already fetched
them on this machine.

**New notes start from a template** if the vault has one: `templates/note.md`,
and `templates/daily.md` for daily notes, with `{{title}}`, `{{date}}` and
`{{time}}` filled in. Without one a note starts with its name as a heading. A
new note opens ready to type in.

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
- In a list, Enter, `o`, `O`, Tab and Shift-Tab work on list items.
- A note with front matter opens with the cursor on the line below it.

Not there yet: block selection (Ctrl-V), macros, Replace mode, `gj`/`gk` on
wrapped lines (they move by whole lines), and counts on insert commands.

`folio-gui --plain` types directly instead of using modes: Ctrl-Z / Ctrl-Y to
undo and redo, Ctrl-F to search in the note, Ctrl-P to find a note, Ctrl-Space
for the menu, Ctrl-S to write to disk, Ctrl-W to close a tab.

Mouse: click to place the cursor, tick a checkbox, or go to something in the
side panel; wheel to scroll.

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
- **Rendering is a view, never a rewrite.** Each line of Markdown is turned
  into what to show plus a map back to the characters it came from, so the
  cursor, selections, search matches and clicks all land on the real text.
  That logic knows nothing about pixels, so a terminal frontend can use it
  unchanged.
- **Typesetting happens off to one side.** The Typst compiler runs on a
  thread of its own. The window asks for the picture of each piece it wants
  to show, draws the ones that are ready, and is woken when more are; until
  then a piece is shown as written. Pictures are remembered by what they are
  of, so scrolling and retyping cost nothing twice, and a document is
  compiled incrementally, only its newest text.

### Crates

| Crate | Role |
|---|---|
| `folio-core` | The vault engine: note CRDTs, file projection, reconciling disk changes, crash recovery, links, labels and headings, search. No async, no networking. |
| `folio-ipc` | Wire protocol (length-prefixed MessagePack), local-socket transport, async client with live replicas. |
| `folio-daemon` | The single thread that owns the vault, the socket server, the filesystem watcher. |
| `folio-editor` | The editor core: modes, motions, operators, search, undo, lists and checkboxes, on a note replica. No UI, so it is tested by feeding it keystrokes. |
| `folio-typst` | Typst inside folio: the compiler with fonts, files and packages wired up, LaTeX math converted to Typst, pieces and pages turned into pictures, and the background renderer that remembers them. |
| `folio-app` | The application without a screen: tabs, the picker, the Space menu, following links, going back, labels, daily notes and capture, the side panel's contents, and how each line of Markdown is shown. Also tested by keystrokes, against a real daemon. |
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

- The side panel is for looking and clicking; it cannot be moved through with
  the keyboard (the pickers do that job), and it does not scroll.
- Labels are added and removed one note at a time; there is no renaming a
  label across the vault, and picking a label does not yet list its notes in
  the window (`folio labels NAME` does).

**Rendering**

- Markdown is read a line at a time. That covers headings, emphasis, code,
  links, lists, tasks, quotations, rules, fenced code and front matter, but
  not tables, images, footnotes, or emphasis that runs across a line break.
- A list item or quotation that wraps continues at the left edge rather than
  under its own text.
- Code blocks are not syntax-highlighted.
- Math in a heading is set at the size of body text.
- A typeset block scrolls as one line: it is on screen whole or not at all.

**Typst**

- LaTeX math is converted to Typst before it is typeset. Common LaTeX works
  (fractions, sums, matrices, cases, aligned equations, the usual symbols);
  rarer commands and packages may not, and an unknown command is reported as
  an unknown variable.
- Packages are not downloaded. A package the Typst command line has already
  fetched is found; any other is an error.
- The preview cannot be clicked to go to the source, has no zoom, and there
  is no export to PDF from inside folio (`typst compile note.typ` on the file
  does that).
- The preview is half the window and only appears when there is room for it.
- Typst source is not syntax-highlighted beyond its headings.
- The first build takes a long while: the compiler is a large dependency.
- One bundled monospace face (JetBrains Mono, with bold and italic); no
  proportional font for prose. Characters it lacks fall back to system fonts.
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
4. **Done** - rendered Markdown, labels, side panel, smart lists, daily notes
   and capture.
5. **Done** - Typst: math and Typst blocks typeset in place, LaTeX math
   converted, `.typ` notes with a live preview beside them. Still owed:
   fetching packages, PDF export, click-to-source in the preview, and splits
   for two notes side by side.
6. **Code blocks.** Run through Jupyter kernels, or a plain command where no
   kernel exists; static output inline, interactive output in a webview.
   This starts with a spike that is still open: embedding a webview inside the
   GPU window on Linux (X11 and Wayland).
7. **Agents.** Embedded terminal pane; the vault as an MCP server; an agent
   panel over the Agent Client Protocol; per-writer undo ("revert what that
   agent just did").
8. **Sync.** Self-hosted relay speaking the same update protocol, device
   pairing, encryption.
9. **Terminal frontend.** Same daemon, editor core and application layer,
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
typed into the vault: use a scratch vault. Either way the frame waits for its
math and pages to be typeset.

To see what a piece of math or Typst comes out as, without the window:

```sh
cargo run -p folio-typst --example typeset -- out.png latex 'E = mc^2'
```

If a build dies with no error message, the machine ran out of memory compiling
dependencies in parallel; add `-j 3`.
