# folio

A keyboard-first notebook for people who write in Markdown and edit with Vim
keys. Your notes are plain `.md` and `.typ` files in a folder. folio shows
them rendered while you edit them, typesets the math, runs the code, and lets
AI agents and other programs work in the same notes at the same time without
anyone's changes being lost.

![A note in folio: rendered Markdown with math, tasks, code and its output, beside the side panel](docs/note.png)

`folio` is a working name. It runs on Windows and on Linux; macOS has not
been tried yet (see [Status](#status)).

## Contents

- [What it does](#what-it-does)
- [Status](#status)
- [Install](#install)
- [First steps](#first-steps)
- [The command line](#the-command-line)
- [Sync](#sync): the same vault on several machines, through a relay you run
- [Using the window](#using-the-window): every key, and what the window does in detail
- [Editing keys](#editing-keys): what of Neovim is there, and what is not
- [In a terminal](#in-a-terminal): the same program without a window
- [How it works](#how-it-works)
- [Known limits](#known-limits)
- [Roadmap](#roadmap)
- [Development](#development)

## What it does

**Writing**

- **Neovim's keys.** Motions, operators, text objects, counts, registers,
  marks, `.`, Visual and Replace modes, `/` search and `:s`. Undo only ever
  undoes your own edits. There is a plain keymap without modes too
  (`folio-gui --plain`).
- **Markdown rendered as you write.** Headings, emphasis, links, task boxes,
  tables, quotations and code are shown as they read; the line the cursor is
  on is shown as it is written.
- **Math typeset in place,** written as LaTeX (`$E = mc^2$`) or as Typst, by
  the Typst compiler built into the program. A `.typ` note has its pages
  beside it (click one to go to where that text is written), exports to
  PDF, and has the packages it imports fetched for it.
- **Code blocks that run where they stand.** In a Jupyter kernel where the
  machine has one for the language, so that later blocks see what earlier
  ones defined; otherwise by Python or the language's usual command. What a
  block prints appears under it as it is printed, with the pictures it
  makes; and what it shows as HTML (a table to sort, a plot to turn) is
  there under it too, alive, in a web view. Code is checked for mistakes
  as it is typed.
- **Help with the writing itself:** spell check, slips put right as you type
  if you ask for that, suggestions for links, labels, LaTeX commands and
  names in code, and pictures pasted or dropped into a note.

**Finding and organising**

- **A vault is a folder.** Find a note by a few letters, search every note,
  follow `[[links]]`, see what links to a note, go back and forward.
- **Labels** (`tags:` in a note's front matter, or `#label` in its text):
  list the notes that have one, and rename, merge or remove a label across
  the whole vault.
- **Folders, and one page for all the notes,** where any note is renamed,
  moved, labelled or deleted. Deleted notes are kept and can be brought back;
  every note has a history, and any version of it can be restored.
- **Today's note, quick capture** to an inbox, and presets that new notes
  start from.
- **Tabs, two panes side by side** (two notes, or two places in one), **a
  side panel** (outline, labels, backlinks, every note), and a menu on Space
  that shows what every key does, so nothing has to be memorised.

**Working alongside programs and agents**

- **Every note is a CRDT.** Any number of windows, command-line calls, agents
  and ordinary programs that write the file can change the same note at once,
  and the changes merge.
- **An agent in a panel beside the note,** over the Agent Client Protocol
  (Claude Code, among others). Conversations are kept between sessions,
  several agents can be at work at once, and what an agent changes is marked
  and can be put back with a key.
- **The vault as an MCP server** (`folio mcp`) for any agent, and a command
  line for scripts: `folio append`, `grep`, `backlinks`, `labels`, `mv`.
- **A terminal in a pane of the window,** for everything that is done at a
  shell: it has every key until you take the keys back.

**Making it yours**

- Eighteen themes (Gruvbox, Solarized, Nord, Dracula, Tokyo Night, Catppuccin
  and more) or a vault's own; the typeface and its size; settings in a list
  that is searched by typing.
- A vault's own commands (programs run on the note), plugins that bring
  commands, and keys that do what the vault says: once you have allowed
  them, since a vault may have come from someone else.

| The menu on Space | A Typst note with its pages |
|---|---|
| ![The Space menu, listing what each key does](docs/menu.png) | ![A Typst note with its typeset pages beside it](docs/typst.png) |

## Status

folio is usable day to day, and runs on Windows and on Linux. Its automated
tests (about 670) and the checks of the window, which draw frames to
pictures, are run on Windows 11.

- **macOS has not been tried.** Nothing in folio is written for one
  platform except the window's own title bar on Windows.
- **New, and less used than the rest:** [sync between machines](#sync),
  folio [in a terminal](#in-a-terminal), pages of output in the note, and
  the asking about what a vault runs.
  What each has and has not been tried with is under
  [Known limits](#known-limits).

The [roadmap](#roadmap) has the detail, and [Known limits](#known-limits)
says what does not work the way you might expect.

## Install

You need a recent stable [Rust](https://rustup.rs) (the 2024 edition). To run
Python blocks you need Python on your PATH; to talk to an agent you need the
agent's own program (Claude Code, say).

What code shows as HTML is shown in the note by the system's own web view,
so the window is built against that:

- **Windows:** nothing to install. It is WebView2, which comes with
  Windows 11 (on Windows 10, with Edge, or as Microsoft's "Evergreen
  WebView2 Runtime").
- **macOS:** nothing to install. It is the WebKit that comes with the
  system.
- **Linux:** WebKitGTK 4.1 and GTK 3, with the files to build against
  them: `libwebkit2gtk-4.1-dev` on Debian and Ubuntu, `gtk3-devel
  webkit2gtk4.1-devel` on Fedora, `webkit2gtk-4.1` on Arch. The page is in
  the note under X11; see [Known limits](#known-limits) for Wayland.

On Windows, from a clone of this repository:

```powershell
.\install.ps1
```

That builds the programs, puts them in `%LOCALAPPDATA%\Programs\folio`,
adds that folder to your PATH and adds folio to the Start menu. After that
`folio` in any terminal, or folio in the Start menu, brings the window up.
`.\install.ps1 -Remove` takes it away again and leaves your notes alone.

Anywhere, without installing:

```sh
cargo build --release -j 3
target/release/folio-gui            # the window
target/release/folio-tui            # the same in a terminal
target/release/folio --help         # the command line
```

(`-j 3` because compiling the dependencies in parallel takes a great deal of
memory.) On Linux the build also needs `pkg-config` and the OpenSSL
development package, which fetching Typst packages uses.

## First steps

```sh
folio                          # the window: the vault that was open last, where it was left
folio open ~/notes             # a folder, as a vault
folio open ~/notes/today.md    # open (or create) a note in the vault it is in
folio tui ~/notes              # the same in this terminal, without a window
```

The first time, folio asks where your notes are: any folder of Markdown
files will do, and nothing in it is changed until you change it. folio keeps
its own files in a `.folio` folder inside the vault, which can be deleted at
the cost of the notes' history and never of their text.

Then, in the window, press **Space** for the menu. The keys worth knowing
first:

| | |
|---|---|
| `Space f` | Find a note by a few letters, or make one by that name |
| `Space s` | Search the text of every note |
| `Space g` | All the notes and folders: open, rename, move, label, delete |
| `Space n n` | A new note, from a preset |
| `Space c` | Capture a thought to the inbox without leaving where you are |
| `Space e` | The side panel: outline, labels, backlinks, every note |
| Enter on a link | Follow it; Ctrl-O comes back |
| `Space r r` | Run the code block the cursor is in |
| `Space a a` | Talk to an agent |
| `Space #` | Every label in the vault |
| `Space ,` | Settings |
| `Space p` | Every command there is, with its keys |

Everything else is under [Using the window](#using-the-window).

The window needs no terminal: `folio-gui` can be double-clicked or started
from a shortcut. If it cannot open, it says why in a box of the system's.
If it ever stops when it should not, it says why the same way and adds it to
`crash.log` beside the list of vaults (`%APPDATA%\folio` on Windows). What it
only warns of is printed where it was started from, or, started from a
shortcut, added to `folio.log` in the same place.

## The command line

`folio init ~/notes` makes a folder a vault. While the window is open, change
the same note from anywhere else and the change appears in the window,
merged:

```sh
folio --as claude append today.md "- added by an agent"   # through the daemon
echo "- added by another program" >> ~/notes/today.md      # straight to the file
folio log today.md                                         # who changed what
folio grep "some text"                                     # search every note
folio backlinks today.md                                   # notes that link to it
folio labels                                               # every label, with counts
folio labels project                                       # notes with that label
folio sync start --relay host:7878                         # sync this vault; prints its pairing code
folio sync join CODE ~/notes                               # join it, on another machine
folio sync status                                          # in step, or what is waiting
```

`folio daemon` runs the vault's daemon on its own, without a window (the
window runs it itself if none is running). Other commands: `ls`, `new`,
`cat`, `insert`, `replace`, `write`, `mv` (a note, or a folder with all that
is in it; links follow), `rm`, `trash`, `restore`, `watch`, and `mcp`, which
serves the vault to an agent (see Agents, below).

`folio relay` runs a relay, through which the machines of a vault reach each
other, and `folio sync` pairs a vault with one: `start`, `join`, `code`,
`status` and `stop`. The window pairs a vault too, under `Space y`. See
[Sync](#sync).

## Sync

The same vault on several machines, each with its own copy, kept in step
through a **relay** that you run yourself. What is written on one machine
appears on the others, merged. Machines that were apart (switched off, on a
train) catch up when they are back, and what each wrote meanwhile is all
kept. The relay only passes things on: everything is encrypted on your
machines, with a key the relay never has.

It takes three steps.

**1. Run the relay** somewhere all your machines can reach: a machine at
home that is always on, or a small server.

```sh
folio relay --listen 0.0.0.0:7878 --data ~/folio-relay
```

**2. On the machine that has the notes,** start syncing the vault. In the
window, `Space y s` asks for the relay's address
(`relay.example.org:7878`); or, at the command line, in the vault:

```sh
folio sync start --relay relay.example.org:7878
```

Either gives a pairing code, which looks like
`04002-0G30G-2GC1R-81450-P30D1-…`: the window lists it, and Enter there
copies it; the command prints it. The code is the vault's key and the
relay's address. Whoever has it can read the vault, so pass it on as you
would a password. `Space y c` lists it again, and `folio sync code` prints
it again.

**3. On each other machine,** join. In the window, `Space v` lists the
vaults, and "Join by pairing code" there asks for the code (Ctrl-V pastes
it) and then for a folder; the window goes to the vault when it has been
fetched. (If you went on typing meanwhile it leaves you where you are, and
the vault is in that list.) Or, at the command line:

```sh
folio sync join 04002-0G30G-2GC1R-81450-P30D1-… ~/notes
```

Either makes the folder a vault (or uses the vault it is), fetches
everything, and from then on keeps it in step. `Space y j` joins the vault
that is open, as `folio sync join` with no folder joins the one it is run
in. The code can be typed in either case, with or without its hyphens, and
with O for 0 or I and L for 1; one that was mistyped is refused, and
nothing is joined.

After that there is nothing to do. Syncing is the vault's daemon's work:
while the window is open, or `folio daemon` is running, the vault is being
synced. Editing never waits for the relay; what is written while it is out
of reach is sent when it is reached again. `folio sync status` says how
things stand:

```
Sync: in step
  relay    relay.example.org:7878
  device   laptop
  in step  2026-11-30 10:22:03Z
```

In the window, the Sync row of the settings (`Space ,`) says the same in a
few words: in step, so many changes waiting, relay not reached, or off.
Enter on it lists what there is to do. For a vault that is synced that is
its pairing code, where Enter copies it, and under the code a row that
stops syncing. For one that is not, it is the ways to sync it: start,
join, and what this machine is called on the others, which is its own name
until another is given there. The same are on the Space menu, under `y`:
`s` start, `j` join, `f` join in a folder, `c` the pairing code, `x` stop.
The status line says once when the relay is lost, and once when it is
back.

The window never waits for the relay. A vault that was started or joined
is sent or fetched while you go on writing: the row says how far it has
got, and the status line says how it went, as the command would have. If
the relay is not reached, a vault that was started keeps its key, and is
sent when the relay is reached; one that was to be joined is left as it
was, and nothing is joined.

`Space y x` or `folio sync stop` forgets the relay and the key on that
machine; the window asks first. The notes stay, there and on the others.

| | |
|---|---|
| `folio relay --listen ADDR --data DIR` | Run a relay. `--max-frame BYTES` is the largest change or file it takes in one piece (64 MB), `--idle-timeout SECONDS` how long a machine may be silent before it is taken to be gone (120), `--room-limit BYTES` how much one vault may keep on it (1 GB), `--max-rooms COUNT` how many vaults it takes (256) |
| `folio sync start --relay HOST:PORT` | Make this vault's key, send the vault, print the pairing code. `--name NAME` says what this machine is called on the others; otherwise it is the machine's own name |
| `folio sync join CODE [FOLDER]` | Join a vault from another machine: in a folder, or in this one. `--name NAME` as above |
| `folio sync code` | Print the pairing code again |
| `folio sync status` | Whether the relay is reached, when the vault was last in step, how much is waiting |
| `folio sync stop` | Forget the relay and the key on this machine; the notes stay |

**What is carried**

- **Every note:** what is written in it, new notes, notes and folders
  renamed and moved, notes deleted (a note deleted on one machine goes to
  the trash on the others) and notes brought back. Two machines that
  changed one note while apart both keep their changes: what they exchange
  is the edits themselves, never whole files. A note renamed on one
  machine and written in on another is the renamed note with what was
  written.
- **The files notes link to:** pictures (`![](assets/chart.png)`), anything
  else a note links to by its path (a PDF, a table of data), and what a
  note names between double quotes, as Typst does
  (`image("plot.svg")`). A file is sent once a note links to it, and
  fetched when a note that links to it arrives. A file changed on one
  machine changes on the others. One changed on two machines while they
  were apart is, from then on, whichever was sent first; the other is
  kept on the machine it was changed on, beside it, as
  `map (from desk).png`.
- **Each note's history,** with who changed what. A change made on another
  machine is that machine's: in `folio log`, in `Space n h`, and where the
  window marks what another writer changed.

**What is not carried**

- The vault's settings (`.folio/settings.json`), its themes, presets and
  plugins, the labels it keeps that no note has yet, conversations with
  agents, and everything else in `.folio`; and never the key
  (`.folio/sync.json`).
- Files that no note links to, hidden files, and a file larger than the
  relay takes in one piece.
- A linked file being deleted, renamed or moved: a picture removed on one
  machine stays on the others.

**Joining a folder that already has notes** merges them in. A note that is
in both and says the same in both (the folder was copied across before) is
one note. Two notes at one path that say different things are both kept:
the one made first keeps the name, and the other is moved beside it, named
for the machine it came from, as `inbox (from laptop).md`. The same happens
when two machines each make a note of one name while apart: today's note,
say. Nothing is merged by guessing, and nothing is dropped.

**The relay** keeps, for each vault, a log of what its machines sent it,
so that a machine that was away can ask for what it missed, and the files
they sent it. It knows nothing of users or accounts: a vault is whoever
has its key. It can be stopped and started, and machines find it again by
themselves, waiting longer between tries the longer it is gone. If its
disk is lost, the machines fill a new one from what they have.

### What the relay and the network can see

Each vault has one key: 32 random bytes from the system, made on the first
machine, kept in `.folio/sync.json` and carried to other machines only in
the pairing code. On Unix that file is readable by you alone; on Windows it
is as private as the rest of your profile. From the key are derived, with
HKDF-SHA256, three things that say nothing of each other or of the key: the
name the relay knows the vault by, a token that lets a machine into the
vault's room on the relay, and the key that everything is encrypted with.
The relay is shown the first two and never has the third. It keeps a hash
of the token, enough to know it again. Everything a machine sends is
sealed with XChaCha20-Poly1305 under a fresh random nonce, bound to the
vault and to what kind of thing it is, by the RustCrypto implementations.

- **The relay, and anyone with its disk, cannot read** what notes say,
  what they are called, where they are, how they are labelled, what is in
  the files they link to or what those are called, or what your machines
  are called. All of that is inside what is sealed. Nor can they change
  any of it unnoticed: what does not open is passed over.
- **They can see** that there is a vault, under a name that says nothing;
  when each machine connects, and from what address; and how often it
  sends, and how much. The sizes of changes and of files show, and so
  roughly when you write and how much. They can tell that two files sent
  to one vault are the same file, not what it is.
- **They can get in the way without reading.** A relay can hold changes
  back, send old ones again, or lose everything. Changes that arrive
  twice or out of order do no harm. Changes that never arrive leave
  machines out of step without their knowing it: run the relay yourself,
  or have someone you trust run it.
- **Someone watching the network** between a machine and the relay sees
  what the relay sees, and also the token, which crosses plain TCP as it
  is. With the token they could fetch the vault's sealed log, and add to
  it: what they add opens nowhere and is passed over, but takes up the
  vault's room on the relay. They still could not read a note, or forge
  one. The relay is best put behind TLS, with a reverse proxy in front of
  it, to hide from the network the little it shows: the token, the
  vault's name, and the shape of the traffic. folio itself speaks plain
  TCP, so each machine then needs the other end of that: a tunnel
  (stunnel, `ssh -L`), or a private network such as WireGuard in place of
  both. What notes say does not depend on any of this. It is sealed before
  it leaves the machine it was written on and opened only on a machine
  that has the key, whatever it passes through between.
- **Losing the key loses access.** There are no accounts and nobody to
  ask. A machine with neither the key nor a copy of the notes cannot get
  them from the relay; every machine that has joined has both.
- **A machine that has the key has all of it:** every note, as it was and
  as it will be, and the means to change and delete them. One cannot be
  shut out afterwards. To stop sharing with a machine, `folio sync stop`
  on the others, and start again with a new key.
- **The key is a file.** Whatever can read your files can read it, as it
  can read your notes. The pairing code is the key, wherever it is typed,
  pasted or shown.
- **This design has not been audited.** It uses standard primitives and
  invents none, but nobody independent has reviewed how they are put
  together, or the code.

## Using the window

**Press Space** (in Normal mode) for a menu of quick actions. What is done
often is one key away: find a note, search all notes, today's note. The rest
is in groups, a second key away, with the keys of a kind together: `a` for
an agent, `n` for the note, `r` for running code, `t` for what can be
switched on and off, `w` for the window and its tabs, `y` for syncing with
other machines. Pressing a group's key
shows what is in it (Backspace goes back), so nothing has to be remembered,
and no key needs Shift. `Space p` lists every command with all the keys that
reach it.

folio says little. A menu lists names, a list has at most a line of keys
under it, a switch is marked or it is not, and what a key does is found in
the menu rather than said beside everything it could be pressed on.

| | |
|---|---|
| Find or create a note | `Space f` or Ctrl-P, type a few letters, Enter |
| New note from a preset | `Space n n`: choose what it starts from, then name it |
| All notes and folders | `Space g`: a folder at a time. Open, add, rename (Ctrl-R), move (Ctrl-M), label (Ctrl-L) or delete (Del); Right goes into a folder, Left back out; typing finds a note anywhere |
| This note | `Space n`, then `r` rename, `m` move, `l` labels, `d` delete: the letters that, with Ctrl, do the same to any note in the list above |
| Another vault | `Space v`: the vaults there are; open another, make one, or join one that is on another machine by its pairing code |
| Other machines | `Space y`, then `s` start syncing this vault through a relay, `j` join it to a vault by a pairing code, `f` join one in a folder, `c` this vault's pairing code, `x` stop. The Sync row of the settings says how the vault stands with its relay, and Enter there lists the same. See [Sync](#sync) |
| What a note was | `Space n h`: its history, a version to a row; Enter brings one back, and `u` undoes that |
| Settings | `Space ,`, or the gear: a list of everything that can be switched or chosen. Type to find one, Up and Down choose, Enter changes it, Left and Right go to what is before or after, Esc leaves |
| Full screen | F11, or `Space w f` |
| Search all notes | `Space s`; Enter opens the match, and `n` goes on to the next |
| Talk to an agent | `Space a a`: a panel beside the note. Enter sends, Esc goes back to the note, Ctrl-C stops it. `Space a h` hides the panel, `Space a e` ends the session |
| Another agent | `Space a c` lists the agents, each with what it is doing. Enter shows the conversation with one; the one that was shown goes on working |
| A new conversation | `Space a n` puts away what has been said with the agent, and starts afresh |
| Undo another writer | `Space a u` puts back what an agent, or anyone else, last changed in this note |
| What others changed | `Space a w`: the notes anyone else has changed, each with who and how long ago. Enter opens one with the change marked; Ctrl-Z puts it back without opening it |
| A terminal | `Space w t`: a shell in a pane along the bottom, which has every key. Ctrl-\ then Ctrl-N gives the keys back to the note, and `Space w t` gives them to the terminal again; Ctrl-\ then Ctrl-W puts the pane out of sight |
| Go to a heading | `Space h` |
| Labels on this note | `Space n l`; Enter puts one on or takes it off, typing a new name makes it |
| Labels of the vault | `Space #`: every label, with how many notes have it. Typing a name that is not there and Enter makes a label that no note has yet, to give to notes later. Enter on a label lists its notes; Ctrl-R gives it another name in all of them (the name of another label makes the two one); Del takes it off them all |
| Today's note | `Space d` opens `daily/YYYY-MM-DD.md` for today, making it if need be |
| Capture a thought | `Space c`, type, Enter: added to `inbox.md` without leaving where you are |
| Tick a checkbox | `Space x`, or click it; on a line with no box it adds one |
| Side panel | `Space e`: buttons for new note, notes and settings; the outline, labels, what links here and every note. All of it can be clicked |
| Rendered or source | `Space t m` |
| Typst preview | `Space t v` shows or hides the pages beside a `.typ` note |
| Export a PDF | `Space n e` writes the PDF of a `.typ` note beside it, by the same name |
| Run code | `Space r r` runs the code block the cursor is in, `Space r a` every block in the note, `Space r s` stops it |
| Keep output, or not | `Space r k`: whether what this block prints is written into the note or only shown |
| Clear output | `Space r c` takes away what the block the cursor is in printed, and `Space r x` what every block of the note printed. The code stays, and `u` puts back what was written in the note |
| Start code afresh | `Space r t` ends what the note's code runs in (its Jupyter kernel, or the session kept for it): what its blocks had defined is forgotten, and the next block that is run starts again |
| Into the output | `Space r i` gives the keys to the page under the block the cursor is in: what it showed as HTML (a table, a plot that can be turned). Ctrl-\ then Ctrl-N gives them back to the note, and so does a click on the note. A click in the page, and the wheel over it, are the page's at any time |
| Output in the browser | `Space r o` opens that page in the system's browser |
| Problems in code | `Space r p` lists them; `]d` `[d` go to the next and the one before |
| Line numbers | `Space t n` goes round: on, relative to the cursor, off |
| Spell check | `Space t s` on or off. `]s` `[s` next and previous misspelling, `z=` other spellings (or right-click the word), `zg` it is a word |
| Suggestions | `Space t a` on or off. While typing: Tab takes one, Down/Up (Ctrl-N/Ctrl-P) choose, Esc waves them away |
| How to write it | `Space ?`: formatting and math, searchable; Enter puts the thing in |
| Follow a link | Enter or `gd` on `[[Note]]` or `[text](note.md)`; a missing note is created |
| Back / forward | Ctrl-O / Ctrl-I, across notes and across jumps within one |
| Backlinks | `Space b` |
| Tabs | `gt` `gT`, `3gt`, Ctrl-Tab, `Space 1`-`9`, `Space w n` and `Space w p`; `:q` or `Space q` closes one |
| Two panes | `Ctrl-W v` or `Space w s` splits the window: the note twice, side by side. `:vs name` puts another note beside this one |
| The other pane | `Ctrl-W w` or `Space w o`; `Ctrl-W h` and `Ctrl-W l` go to the left and the right one. A click does it too |
| Close a pane | `Ctrl-W c`, `:q` or `Space w c` closes the one with the keys; `Ctrl-W o` closes the other |

In a picker: type to filter, Up/Down (or Ctrl-N/Ctrl-P, Tab) to choose, Enter
to accept, Esc to leave.

A line that is typed in (the line a list is searched by, a name that is
asked for, what is said to an agent) is typed in wherever its cursor is:
Left and Right, Home and End move it, with Ctrl a word at a time; Backspace
and Delete take what is either side of it, Ctrl-W the word before it and
Ctrl-U all that is before it. Ctrl-V or Shift-Insert puts in what has been
copied, as one line. What an input method is composing is shown where it
will go, in such a line as in the note.

Links are written `[[Note name]]` (found anywhere in the vault, whatever its
case or folder) or as ordinary Markdown `[label](relative/path.md)`.

### What the window does, in detail

**Markdown is shown rendered.** Headings are larger, `**bold**` is bold,
links show only their text, tasks have boxes to tick, `~~struck~~` has a
line through it, code and quotations are set apart, and the markup
characters are out of sight. The line the cursor is
on (or the lines of a selection) is shown exactly as written, so what you edit
is always the real text. Nothing about the file changes; `Space t m` shows the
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

A vault can keep labels that no note has yet, so that the names you mean to
sort by are there before the first note that wants one. In the list of the
vault's labels (`Space #`), type the name and press Enter. A kept label is
listed there with "no notes", is among the labels to give a note
(`Space n l`), and is suggested after a `#`; it stays kept when notes have
it, and so is still there when the last of them gives it up. Del on it
there forgets it. `folio labels` lists kept labels too, with a count of 0.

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
A click on a page puts the cursor where what was clicked on is written, to
the letter, and brings that into view; the pages stay as they were clicked.
`Space n e` writes the document as a PDF beside the
note (`work/paper.typ` as `work/paper.pdf`), from the text as it is on
screen, and the status line says when it is written; a text that cannot be
typeset is not exported, and the status line says what is wrong with it.
(While the window is split in two the pages are not shown: the second pane
has their room. `Space n e` still writes the PDF, of the note in the pane
that has the keys.)

**Typst packages are fetched when they are wanted.** `#import
"@preview/cetz:0.3.4"` in a `.typ` note, a block of Typst or a piece of
math works whether or not the package is on the machine: one that is not
is fetched from Typst's registry, `packages.typst.org`, into the folder the
Typst command line keeps its downloads in, so that folio and the command
line each find what the other has fetched. While it is on its way, the
pages (or the status line, for a block in a note) say `Fetching
@preview/cetz:0.3.4…` and nothing is marked as wrong; when it has arrived,
what was waiting for it is typeset by itself. If it cannot be fetched,
what went wrong is said where an error would be: that there is no such
package, or no such version (and which is the latest), or that the registry
could not be reached. Nothing is asked of anywhere but the registry, over
HTTPS, and nothing is sent but the request for the package. "Fetch Typst
packages" in the settings (or `Space t p`) switches it off; a package that
is not on the machine is then not found, and says so. The switch is yours
and not a vault's: as it is set in one vault, so it is in the next.

**Two notes side by side, or one note twice.** `Ctrl-W v` (or `:vs`, or
`Space w s`) splits the window into two panes with a hairline between them.
To begin with both show the note you were in, at the same place: scroll one
away, and you have two parts of a long note in view at once. `:vs name`
shows another note beside this one instead.

![One note in two panes, at two places](docs/split.png)

One pane has the keys. Its cursor is the solid one, the status line and the
side panel speak for it, and its tab is the one marked in the row of tabs;
the other pane has a hollow cursor, and its tab a fainter mark. `Ctrl-W w`
gives the keys to the other pane, `Ctrl-W h` and `Ctrl-W l` to the left and
the right one, and so does a click in it. Whatever opens a note opens it in
the pane that has the keys: finding one, following a link, going back, `gt`,
a click in the side panel or on a tab. The other pane stays as it is.

Each pane has its own cursor and its own place, and lays the note out to its
own width. One note in both panes is one note: what is typed in one is in
the other as it is typed, and its undo history, marks, registers and search
are the note's and not a pane's, as a buffer's are in Neovim whatever
windows show it. The pane without the keys stays on the text it was showing
when lines are added or taken away above it.

`Ctrl-W c` or `:q` closes the pane that has the keys, and `Ctrl-W o` the
other one; the notes stay open in their tabs. With one pane they close the
tab, as `:q` always did; `Ctrl-W c` stops at the last tab, where `:q` goes
on to close the window. There are two panes at most, in equal halves. Where
the window has less than 480 pixels of room for the note, only the pane
with the keys is shown, and `Ctrl-W w` shows the other.

**Code runs where it stands.** With the cursor in a code block, `Space r r`
runs it. What it prints is written into the note, in a block marked `output`
right under the code, and pictures it makes are saved in the vault and linked
under that:

````markdown
```python
import matplotlib.pyplot as plt
plt.plot([1, 4, 9])
print("done")
```
```output
done
```
![output](assets/run-5d1c0a9e3b.png)
````

The output is ordinary text in the note: it is there next time, other tools
and other writers see it, and running the block again replaces it. While a
block is still running, what it has printed so far is shown under it, a line
as it comes, and is written into the note when the block has finished;
stopping a block (`Space r s`) keeps what it had printed by then. Python
runs in a session that lasts while the note is open, so a block can use what
an earlier one defined; the value of a block's last line is shown, as at a
prompt; and figures drawn with matplotlib are picked up without being saved
by hand. JavaScript, shell, PowerShell, Ruby, Lua, Perl, PHP, R, Julia and Go
run a block at a time, each on its own, if the program for them is installed;
a picture such a block writes into the folder named by `FOLIO_OUT` is shown
too. Code runs in the note's folder, and only when you ask.

**Output does not have to be written down.** A block opened with
` ```python nosave ` has what it prints, and the pictures it makes, shown
under it and not put in the note: the file holds only what was typed into
it, and the output is made again by running the block. `Space r k` in a block
changes which it is, says so on the block's first line, and takes what it
last printed out of the note or puts it in. The settings say what blocks do
that do not say for themselves ("What code prints": kept in the note, or
only shown), and ` ```python save ` keeps a block's output whatever the
settings say. What is only shown is gone when the window closes. If you
would rather it were there whenever a note is opened, the settings have
"Code run when a note opens", which runs such blocks then (and the note's
other Python before them, so that they have what they build on). It is off
unless you turn it on, because it means that opening a note runs its code.

**Jupyter kernels are used where there are any.** If the machine has a
Jupyter kernel for the language a block is in (`jupyter kernelspec list`
names the ones there are), the block is run in that. Every such language
then keeps what one block defines for the next, and can show what it shows
in a notebook:

- What is printed appears under the block as it is printed.
- A picture (PNG, JPEG, GIF or SVG, as a figure drawn with matplotlib is)
  is saved in the vault and linked under the output, like any other.
- What goes wrong is shown as its traceback.
- What can only be shown as HTML, a table or a plot that can be turned, is
  saved as a page beside the pictures and linked under the output, and
  the page is shown in the note, under that. The text a kernel sends with
  it is written too where it says something, as a table's rows do, and
  left out where it only names what was shown
  (`<IPython.core.display.HTML object>`).

**A page of output is in the note, and alive.** It is shown by the system's
own web view, in a room under its block as wide as a block of code and as
tall as the page is, up to six tenths of the pane; a page taller than that
scrolls in its room. It moves with the note. A click in it is the page's,
whoever has the keys: a column is sorted, a plot is turned, a button is
pressed. The wheel over it scrolls the page if the page has further to go,
and the note if not.

The keys are the note's until the page is asked: `Space r i`, with the
cursor in the block or in its output, gives them to the page, and the
status line says `OUTPUT` while it has them. Ctrl-\ and then Ctrl-N gives
them back, as it does from the terminal (a page may want Esc for itself),
and so does a click on the note. A link followed in a page opens in the
system's browser, and `Space r o` opens the whole page there. Only a page
is opened so: what a note links where a page goes, and is not a page of
HTML, is left alone, since the system would do with it what it does with
files of its kind, and a note from someone else could link a program.

The page is there again when the note is next opened, from the link that
was kept under the output; running the block again loads it afresh, and
clearing the output takes it away. A note in both panes has it in both.
While a menu or a list is up the page is out of sight, and its room is
left empty: a web view is a window of its own, which nothing of folio's
can be drawn over.

A page is what your own code made, and is treated as a page from anywhere
all the same. It is served to the web view by folio, under an address of
its own that has that one file and nothing else behind it, so it is not a
`file:` page with the run of the disk. It can tell the window three things
and no more: how tall it is, that the keys are to go back, and that the
wheel was turned over it. It may run scripts and use the network, as plots
do to fetch what draws them; it downloads nothing, opens no windows, is
not given the camera or the microphone, and has no developer tools.

"Output in the note" in the settings switches all of this off: a page is
then a link in the note and a page in the browser, as it is anyway on a
machine where no web view can be made (the status line says so once).

Each open note has a kernel to itself, started by the first block that is
run in it and ended when its tab is closed, the vault is left or the window
quits. `Space r s` tells the kernel to leave off what it is doing: it is
still there afterwards, with all it had defined. Told a second time, or if
it has not left off in five seconds, it is ended instead. `Space r t` ends
it on purpose, so that the next block starts afresh. A block can name the
kernel it wants instead of a language (` ```ir `, ` ```python3 `).

A command named for a language in the vault's settings (`"run"`, below) is
used whatever kernels there are, and "Jupyter kernels" in the settings
switches them off altogether: code then runs as it does on a machine that
has none.

**Code is looked over as you write it.** Python that will not parse is
underlined in red, where it stops making sense; a name that nothing in the
note defines, and something imported and never used, are underlined in the
colour of a warning. The blocks of a note are read together, as they run:
one may use what another defines. JavaScript that will not parse is marked
too, and so are a block of code or of math that is never closed, and math
that cannot be typeset. With the cursor on something marked, the status
line says what is wrong; `]d` and `[d` go from one to the next, and `Space r p`
lists them all. Nothing is run to find any of this out. It can be switched
off in the settings.

**Names are suggested as you type code.** In Python: what the note's own
code defines (with what it is: a function and its arguments, a class, a
variable), what comes with the language, and after a full stop what is in
the thing before it, for modules that came with Python or were installed
(`np.lin` offers `linspace`, `linalg`). In JavaScript and shell: the words of
the language. In any language: the names already written in the note's code
of that kind. In a Typst note or block, `#` offers Typst's functions, each
put in with the cursor where its first argument goes.

**Pictures** are written the Markdown way, `![what it shows](path.png)`, and
shown in place: on a line of their own, or within a sentence. Paste one from
the clipboard (`p`, or Ctrl-V while typing) or drop a file on the window, and
it is saved under `assets/` in the vault and linked from where the cursor is.
PNG, JPEG, GIF, WebP and SVG are shown, at their own size or as large as fits.

**Spelling** is checked as you write, with a dotted line under what is not a
word. Only prose is checked: code, math, links, labels and names in capitals
are left alone, and so is the word you are still typing. The dictionary is
English and built in; words you accept with `zg` are kept with the vault.
`z=` on a marked word, or a right-click on it, lists what it may have been
meant to be, and ends with a way to keep it as it is.

**Slips can be put right as you type**, if you turn that on in the settings
("Spelling corrected while typing"; it is off to begin with). A word is
corrected as you finish it, and only where there is no doubt what was meant:
two letters changed round (`teh`, `recieve`), or one letter out with only
one word it could be (`adress`). `wich` could be *which* or *witch*, and is
left for you. The status line says what was changed, and Backspace straight
afterwards puts back what you typed. A correction is part of the typing it
was made in, as an abbreviation is in Neovim: `u` undoes the two together.

**Help with what to type.** In a piece of math, a backslash lists the LaTeX
commands that fit what you have typed, each with what it gives, and Tab puts
one in with the cursor between its braces. `[[` lists the vault's notes, `#`
its labels, and three backticks the languages a code block can hold. `Space ?`
is a reference of how formatting and math are written, to look up or to
insert from.

**What is switched on stays on.** Line numbers, spell check and correction,
suggestions, the checking of code, what is done with output, the rendered
view, the side panel (and which of its folders are closed) and the Typst
preview are each remembered for the vault, in `.folio/settings.json`.

How the window looks, and what it does as you type, is yours and not a
vault's: the theme, the typeface and its size, line numbers, the rendered
view, the Typst preview, the side panel, spell check and correction,
suggestions, the checking of code, and whether the view glides. So is
whether Jupyter kernels are used, which is about the machine and what is
installed on it, and whether pages of output are shown in the note. So is
whether code runs by itself when its note is opened, which a vault is never
let say for you: a vault that came from someone else does not get its code
run by being opened. Nor is a vault let say which shell a terminal runs, or
what an agent is started with: its model, and the mode it works in, which
for some agents is how much it asks before it acts. Those are
kept as well in `settings.json` beside the list of vaults
(`%APPDATA%\folio` on Windows), and what is there holds in every vault:
choose a theme in one, and the next one you open has it. What is about a
vault's notes stays the vault's: what new notes start from, what code is
run with and whether what it prints is kept, its own commands, keys and
agents.

The vault's file can also name the command to
run a language with: `"run": {"python": "python3.12"}`. That is a program
the vault names, and like the others it names it is used once you have
allowed it (see "What a vault asks to run", below). The file can be written
by hand, and a slip in it costs only the slip: a setting that cannot be
read is as usual, the status line says which, and the rest are as written.
The file as it was is kept beside it as `settings.unreadable.json`, since
the next change of a setting writes the file again. What is changed in
the file while the window is open (by hand, or by another window on the
vault) is kept when a setting is next changed here. Two things in it do
not come to hold in the window by that: what is yours, which stays as you
have it, and what the vault asks to run, which is asked about.

**New notes start from a preset**: a note to copy, with the labels and
headings its kind of note always begins with. `Space n n` lists them. Those
that come with folio are `note` (a title and an empty `tags:` to fill),
`meeting`, `project`, `reading`, `lab`, `daily` and `plain`, each already
labelled as what it is. One of them is the usual one, which a note made any
other way starts from; "make usual" on the list, or the settings, changes
which. A vault changes them and adds its own by keeping notes in a
`templates` folder (`templates/meeting.md` is the preset `meeting`); "edit"
on the list opens one there. `{{title}}`, `{{date}}` and `{{time}}` in a
preset are filled in. A new note opens ready to type in.

**Agents work in the vault with you.** `Space a a` opens a panel beside the
note and starts an agent in it: Claude Code to begin with, or whichever the
settings name (`Space a c` chooses). What you type there is said to the
agent, along with which note is on screen; what it says, what it means to
do, and each thing it does are shown as they happen. When it asks leave to
do something, the answers it offers are listed: `y` allows, `n` refuses, a
digit or a click picks one. Ctrl-C stops it mid-answer. What the agent
says is Markdown, and is shown as Markdown is in a note: headings, emphasis,
lists, quotations, and code in the colours of its language.

The top of the panel says which agent it is and which model is answering.
`Space a m` lists the agent's models and `Space a o` whatever else it lets
be chosen about a session (how hard it thinks, how freely it acts); both are
whatever the agent offers, by the names it gives them. The name and the
model at the top of the panel can be clicked for the same lists. What is
chosen for an agent is kept, and chosen again the next time it is started.

**Several agents can be at work at once.** `Space a c` lists the agents the
settings name, each with what it is doing: working, asking, idle. Choosing
another shows the conversation with that one, and starts it if it is not
going. The one that was being talked to is not ended. It keeps its session
and goes on with what it was told to do, out of sight, with the vault's
tools as before; choosing it again shows its conversation as it stands. The
panel shows one conversation at a time, and its top says whose. When an
agent that cannot be seen asks leave for something (another is being
shown, or the panel is hidden), the status line says which agent and what
for until it is answered.

While the panel has the keys the status line says AGENT. Esc gives them back
to the note, in Normal mode whatever the note was left in, and `Space a a`
takes them to the agent again. `Space a h` (or Ctrl-W in the panel, or
"Hide" at its top) puts the panel out of sight while the agent goes on with
what it is doing; `Space a e` (or "End") ends the session, and with it every
program the agent started. If another agent is going, its conversation is
then the one shown, the one that is asking something before any other.

What is said with an agent is kept with the vault, a file to a conversation
(`.folio/talks`). The next time the agent is talked to there, on another day
or after its session was ended, the conversation is as it was left, and the
agent is asked for the session it had. One that can take a session up again
goes on knowing what was said in it. One that cannot is given a new session
under the old conversation, with a line there to say where what it
remembers begins. `Space a n` puts the conversation away and starts with
nothing said; what is put away is kept, in `.folio/talks/kept`.

folio speaks the Agent Client Protocol to the agent, so any agent that
speaks it can be used. Which there are is in the vault's settings, each with
the command that starts it:

```json
"agent": "Claude Code",
"agents": [
  { "name": "Claude Code", "command": "npx", "args": ["-y", "@agentclientprotocol/claude-agent-acp"] },
  { "name": "Gemini", "command": "gemini", "args": ["--experimental-acp"] }
]
```

Those two are the agents folio comes with. Any other that a vault names is
a program the vault asks to have run, and is not among the agents there are
until you have allowed that (see "What a vault asks to run", below): until
then the agent talked to is one of folio's own, whichever the vault's file
says.

folio keeps no account with anyone. An agent is its own program, signed in
to as that program is: Claude Code uses whatever `claude` on this machine is
signed in to (`claude`, then `/login`, in a terminal), and the panel says so
when an agent will not open a session for want of it. The program that lets
Claude Code speak the protocol has been renamed more than once; settings
saved under an older name are brought up to date when they are read. When
an agent stops, or cannot be started, the panel says what it said for
itself.

The agent is handed the vault's own tools, and what it writes goes through
the vault's daemon like anyone else's writing. So it appears in the window
as it is written, merges with what you are typing, and is in the note's
history under the agent's name. It reads and writes only inside the vault
through folio; what it does with tools of its own is its own affair, and it
asks before it does it.

**A terminal is a pane of the window.** `Space w t` opens one along the
bottom, under the note and whatever is beside it: a shell, started in the
vault's folder, so that command-line programs (agents among them) are used
without leaving the window. While it has the keys the status line says
TERMINAL, and every key is the shell's: Esc, Ctrl-C, Ctrl-W, Space, Tab,
the arrows and the function keys go to whatever is running there, so that
an editor, or an agent's own interface, works in it. Two things are kept
back. Ctrl-\ and then Ctrl-N gives the keys to the note again, in Normal
mode, as it leaves terminal mode in Neovim; and Ctrl-\ and then Ctrl-W
puts the pane out of sight, as Ctrl-W does an agent's panel. `Space w t`
gives the keys to a terminal that has not got them, in sight or out of it,
and puts one that has them out of sight. A click on the note, or on the
pane, says which of them the keys are for. Where the window is split in
two, the terminal is under both panes, and the keys go back from it to the
pane that had them, or to the one that is clicked. Out of sight, the shell goes on
running. It ends when it is told to (`exit`), which closes the pane; when
the window closes; and when another vault is gone to. What is running in
it ends with it.

Ctrl-Shift-V and Shift-Insert put in what has been copied. The wheel goes
back through what has gone off the top of the pane, and typing comes back
to the latest. The colours are the theme's: the sixteen that programs ask
for by name are made from the theme's own, and what is written in them is
kept readable on whatever it is written on, in a light theme as in a dark
one. The shell is PowerShell on Windows (`pwsh` where that is installed)
and `$SHELL` elsewhere; `"shell": "nu"` in your own `settings.json`, beside
the list of vaults, names another, with what it is to be given after it. A
vault's own file is not asked: a vault that came from someone else does not
say which program a terminal runs.

**Any agent can use the vault, with or without the window.** `folio mcp`
serves it over the Model Context Protocol: listing, reading and searching
notes, editing a stretch of one, appending, creating, moving (links follow),
deleting and restoring, backlinks, labels and history. For Claude Code:

```sh
claude mcp add folio -- folio --vault ~/notes mcp
```

It runs the vault's daemon itself if nothing else is, and a window opened
meanwhile joins it; when the agent goes, the window takes the vault over
without losing what was typed.

**What others change is marked, and can be put back.** When an agent, or
another window, or another program changes the note on screen, the status
line says who changed how much, and the lines have a bar in the margin for
a few minutes. `Space a u` puts back the last such change, if it is still as
they left it; that is then a change of your own, which `u` undoes. Your own
`u` never undoes anyone else's writing.

An agent often changes notes that are not open. `Space a w` lists every
note that someone else has changed since this window opened the vault and
that is still as they left it, the last changed first, each with who it was
and how long ago. Enter opens the note with what they changed marked, as
above, and the cursor on it. Ctrl-Z, or "undo" on the row, puts the note
back as it was before they changed it, all of what they did to it at once,
without opening it. That is one change of your own in the note's history,
which `Space n h` shows like any other. A note they made, which was not
there before, is listed as new, and is put back by deleting it (Del, which
asks first). Where two writers changed a note one after the other, the
later is put back first, and the note is then listed as the earlier left
it. While the list is up it is made again whenever an agent finishes what
it was doing.

**Deleted notes are kept**, and the page of all notes has a row for them,
to bring them back from: to where they were, with their history, or beside
there under another name if something else is there now.

**A note can be made what it was.** Every change to a note is kept, with who
made it and when. `Space n h` lists what the note has been: a row for each
stretch of one writer's work, the latest first, with how many lines it added
and took away. Enter makes the note what it was just after that stretch.
That is a change like any other: whoever else has the note sees it, it is in
the history itself, and `u` undoes it.

**Links follow what they lead to.** When a note is renamed or moved, in the
window or by an agent or from the command line, every link to it is written
again to find it: `[[Old name]]` becomes `[[New name]]`, a path becomes the
new path, each with its label and heading kept. Links in the note that
moved, to other notes and to pictures, are written again to be found from
where it is now. A folder moves the same way, whole. `[[Note#Heading]]`
goes to the heading.

**Tables are set out in columns.** A Markdown table (rows that start with
`|`, the second ruling off the head) is shown with its columns aligned and
its head bold, left, right or centred as its rule says. The row the cursor
is on is shown as it is written.

While a table is being typed it keeps itself in order. Tab goes on to the
next cell and Shift-Tab back to the one before, and the table is written
again with its columns in line; Tab in the last cell starts another row. A
row typed by itself (`| Name | Age |`) becomes a table the first time Tab is
pressed at its end: the rule is put under it. Leaving off typing in a table
puts its columns in line too.

**Code is in colour**: the words of the language, text, numbers, comments
and what is called, for Python, JavaScript and TypeScript, Rust, Go, the
C family, shell, SQL, Lua, Ruby, and JSON, TOML and YAML.

**The window is yours to change.**

- *Colours.* The settings choose a theme. `dark` and `light` are folio's
  own, and the ones programmers know by name come with it: Gruvbox and
  Solarized (each dark and light), Nord, Dracula, One Dark, Tokyo Night,
  Catppuccin (Mocha and Latte), Monokai, Rosé Pine, Everforest, Kanagawa,
  and GitHub (dark and light). In the list of them, the one being looked
  at is shown at once, before it is chosen; in the settings, Left and
  Right go through them without the list. A file in `.folio/themes` adds
  one: `paper.json` there is the theme `paper`. It says which of those
  that come it starts from (`"base": "nord"`) and the colours that differ,
  such as `{ "base": "light", "background": "#fbf7ee" }`.
- *Commands.* A vault can have commands of its own: programs, in any
  language, run on the note. Each says what it is given (nothing, what is
  selected, or the whole note) and what is done with what it prints (said
  on the status line, put in at the cursor, put in place of what it was
  given, or added to the end). They are listed with every other command
  (`Space p`), and can have a key in the Space menu:

  ```json
  "commands": [
    { "name": "Sort lines", "key": "S", "run": "sort",
      "input": "selection", "output": "replace" }
  ]
  ```

  The program is told the vault, the note and the cursor's line in
  `FOLIO_VAULT`, `FOLIO_NOTE`, `FOLIO_NOTE_FILE` and `FOLIO_LINE`.
- *Plugins.* A folder in `.folio/plugins` with a `plugin.json` listing
  commands in the same way, and the programs they run beside it, is a
  plugin: something to copy from one vault to another.
- *Keys.* Which key of the Space menu does what can be changed, for folio's
  own commands and the vault's: `"keys": { "x": "find-note", "rt": "Sort lines" }`.
  A key is one character, on the menu itself, or the key of a group and
  then one character, in that group. A command's name for this is as it is
  called with dashes: `find-note`, `daily-note`, `toggle-checkbox`.
- And, as before: the command each language runs with, the presets new
  notes start from, and the agents there are.

**What a vault asks to run, it is asked about.** A vault is a folder, and a
folder can have come from someone else: cloned, downloaded, shared. Its
settings and its plugins can name programs: commands of its own, keys of
the Space menu (which can put one of those commands under a key you know
for something else), agents, and what code in each language is run with.
None of that is used until you have allowed it, on this machine. When a
vault that asks for any of it is opened, a list says what it asks, in
full: each thing by what it is called, with what kind of thing it is and
the key it wants, and under it the command as it would be run, on as many
rows as that takes. The first two rows are the answers: "Leave off", which
is the one chosen to begin with, and "Allow". It is a list like the others,
with the same keys; what is typed finds something in what is asked, and
chooses neither answer. Esc puts it away with nothing answered, and the
vault is asked about again the next time it is opened.

Until it is allowed, the vault is as folio comes. Its commands are not on
the menu or in the list of commands, the keys are folio's own, the agents
are the two folio comes with, and code is run, and looked over, by what
folio would run it with. The vault's file goes on saying what it said: a
setting changed meanwhile is written without any of it being taken out.

What you answer is kept with what is yours, in `trust.json` beside the list
of vaults, and never in the vault: nothing in a vault can say that the vault
is allowed. It is kept for that folder and for exactly what was asked. A
vault that comes to ask for anything else (another command, one word of a
command, a plugin put in its folder) has none of it used, what was allowed
before no more than the rest, until that has been allowed too; and the same
vault copied somewhere else is asked about there. What a vault asks is
looked at when it is opened, when a setting is changed (which reads its
file again), and before its commands are listed, one of them is run, an
agent is started or a block of code is run. "Trust" in the settings says
how it stands (nothing asked, allowed, or off) and opens the same list, to
allow what was left off or to take back what was allowed. An agent of the
vault's that is running when it is taken back is ended, and so is a block
of code that a command of the vault's is running.

**A vault is a folder of notes, and there can be several.** `Space v` lists
the vaults that have been opened on this machine, the one that is open
first. Enter goes to another: the window leaves this vault as it is and
shows that one, at the note it was left at. "Open a folder as a vault" asks
for a folder's path (Tab carries what is typed on as far as the folders
there allow, and `~` is your own folder): any folder of Markdown notes will
do, and its notes are left exactly as they are, with a `.folio` folder put
beside them. "New vault" makes the folder too, and "Browse" asks with the
system's own dialog for choosing a folder. "Join by pairing code" has a
vault that is on another machine here too: see [Sync](#sync). A folder
dropped on the
window is offered the same way. Delete takes a vault off the list and
leaves its folder alone. A vault whose folder has gone is marked missing,
and choosing it makes nothing where it was. The folder all your files are
in, and a whole disk, are not taken for a vault: a vault is a folder in
one. The list is kept with your other settings for
programs (`%APPDATA%\folio` on Windows, `~/.config/folio` on Linux), which
is how folio, started by itself, knows where to go; the very first time,
with nowhere yet to go, it starts in a folder of its own there and shows
the list.

**Labels in a note's header are offered as they are typed.** On the `tags:`
line of a note's front matter, or in the list under it, a label is written
without its `#`; the labels the vault has that the note has not are listed
as soon as there is somewhere to put one, and narrow as you type.

**Text is sharp, and names have pictures.** Every character is a whole
number of pixels wide, at any text size and any scaling of the display: the
size asked for is taken to the nearest at which that is so, since letters
set between pixels look soft. The soft edges of letters are mixed with
what is behind them in the way that suits the theme: a dark theme as
light is mixed, a light theme as colours are (the way browsers do it), so
that dark letters on a light ground are as full as light ones on a dark
ground, and not thin and grey. What can be pressed has rounded corners:
the buttons, the switches, the boxes of lists, the labels. Where a Nerd Font is installed (any typeface
with "Nerd Font" in its name), commands, notes, folders and the rest have a
small picture beside their names in the Space menu, in lists and in the side
panel; where none is, they have their names alone.

**The view glides.** When the cursor goes out of sight the view follows it
by just as much as it needs, to the pixel: a line with a picture in it can
be most of the window tall, and going by whole lines made the view jump by
that much. It gets there over a few frames rather than at once, and so does
the wheel, which moves by so much text and not by so many lines of the
note. A jump far away (`G`, a search, a link) is gone to at once. The
settings, or `Space t g`, switch the gliding off; the view then moves the
same distances in one step.

**Notes are kept in folders**, and `Space g` is the page for looking after
both. It shows one folder at a time: the folders in it, each with how many
notes it holds, then its notes with their labels. Enter or Right goes into a
folder, Left or Backspace back out, and typing finds a note anywhere in the
vault by its path. From there:

- "+ New note" makes a note in the folder being shown, from a preset; "+
  New folder" makes a folder in it, which can be several deep at once
  (`projects/2026/q3`).
- A note is renamed where it is or moved by giving it another path
  (Ctrl-R), or put in a folder chosen from a list (Ctrl-M); and its labels
  are put on it and taken off it from a list of the labels there are
  (Ctrl-L), without the note being opened. The row that is chosen shows
  these as buttons too, and the line under the list says the keys for
  what can be done to that row.
- A folder is renamed or moved the same way, and takes with it every note
  in it, the folders in it, and anything else that is there.
- Deleting asks first, and the question is answered rather than searched:
  `y` is yes, `n` is no, Enter gives the answer that is chosen (which
  starts as no), and nothing else that is typed means anything. A deleted
  note is kept in the vault's trash; a deleted folder is its notes
  deleted, and the folder itself goes if nothing else is left in it.
  Deleting the only note that is open, the inbox included, leaves a new
  inbox to write in.

**What is done to a note is done one way.** Renaming, moving, labelling
and deleting are the same four things wherever they are asked for, by the
same letters: `r`, `m`, `l` and `d`. In the Space menu's Note group they
are done to the note being shown (`Space n r`, and so on); in the list of
all notes, with Ctrl, to the note that is chosen there. Each asks the same
question the same way, and each goes back to where it was asked from when
it is done or given up with Esc: to the note, or to the list as it was
left, with what was typed there and the same row chosen. (If the row has
gone, because the note was deleted or is somewhere else now, the list
shows its folder again.) In a list of labels, the label that was just
chosen stays the one chosen, so that Enter again puts it back as it was.

Pictures stay in view through all of this: when a note moves, or a folder
with pictures in it does, the paths written in the notes that show them are
rewritten to lead to the same files. The side panel lists the vault the
same way, folders first, and a click on a folder opens it out or closes it
up.

**The pointer can do what the keys do.** Drag to select text, double-click
for a word, triple-click for a line, Shift-click to select up to there; then
Delete or Backspace removes it, and `d`, `c` and `y` work as on any
selection. Every list and the quick-action menu can be clicked, rows show
what else can be done with them as buttons, and the wheel scrolls whatever
it is over: of two panes, the one under the pointer, whichever has the
keys. A click in the other pane gives it the keys and puts the cursor
there. The pointer shows what a press would do: a text cursor over the
note, a hand over what can be clicked, arrows on the window's edges. Tabs can be clicked, and `Menu` at the end of the status line
opens the quick actions without a key.

**Settings are a list like the others**, `Space ,`: a box over the note
with a line to type in, as the lists of notes and of commands are, and the
same keys. What is typed narrows the settings down, by their names, by the
section they are in, or by what they say of themselves (`spell`, `code`,
`size`). Up and Down (or Tab, or Ctrl-N and Ctrl-P) go from one to the
next, Enter does what the chosen one does, and Esc puts the list away. A
gear at the end of the status line, beside the menu, opens it for a
pointer, and so does the gear in the side panel.

The rows are in sections (Appearance, Window, Writing, Code, Agent,
Vault), each with what the setting is now at its right-hand end: a switch,
one of a few choices, a number, or a name. Enter puts a switch over, goes
on to the next of a few choices, or lists what a name could be (the
themes, the typefaces, the presets, the agents), and the settings come
back as they were left when one is chosen or none is. Left and Right
change the chosen row where it stands: a switch off or on, a number
smaller or larger, a theme, typeface or preset to the one before or after.
The row that is chosen says what it does. Everything can be clicked, each
part of a control by itself.

In it: the theme; the typeface the note is set in (any installed one whose
characters are all one width) and the size of its text, which the line
numbers follow; line numbers; the rendered view; smooth scrolling; the
whole screen; the side panel and the Typst preview; spell check, spelling
corrected while typing, and suggestions; whether Typst packages are
fetched; the preset new notes start from;
the checking of code, whether what code prints is kept in the note,
whether code runs when a note opens, whether Jupyter kernels are used, and
whether what code shows as HTML is shown in the note;
the agent; and the vault, since these are the vault's settings, with how it
stands with its relay and whether what it asks to run is allowed.

**The window has a frame of its own** (on Windows). The bar across its top
is the tabs at one end and the window's buttons at the other, in the
theme's colours, so that the window is all of a piece. The rest of the bar
is what the window is moved by; a double click on it makes the window as
large as the screen, or as it was, and the edges and corners resize it.
F11 (or `Space w f`, or the settings) puts it over the whole screen and
back. The size the window is left at is the size it opens at the next
time. More tabs than fit move along so that the one being shown is in
view. `folio-gui --system-frame` leaves the frame to the system.

### Editing keys

The modal keymap follows Neovim.

| | |
|---|---|
| Move | `h j k l`, `w b e ge` (`W B E`), `0 ^ $ g_`, `gg G`, `H M L`, `{ }`, `%`, `f F t T ; ,`, `+ -`, marks (`ma`, `'a`, `` `a ``, `''`), counts |
| Scroll | Ctrl-D/U/F/B, Ctrl-E/Y, `zz zt zb` |
| Insert | `i a I A o O`, with a count to type it that many times (`3ix`); `R` types over what is there. Esc, Ctrl-[ or Ctrl-C to leave. Ctrl-W, Ctrl-U, Ctrl-T/D, Ctrl-R *register* |
| Change | `d c y > < gu gU g~` with any motion or object, doubled for lines; `x X D C Y s S r J gJ ~`; `.` repeats |
| Objects | `iw aw`, `ip ap`, quotes and brackets (`ci"`, `da(`) |
| Select | `v`, `V`, then an operator; `o` swaps ends, `gv` reselects |
| Registers | `"a`-`"z`, `"A` appends, `"0` last yank, `"_` discards, `"+` clipboard |
| Undo | `u`, Ctrl-R. Undoes only your own edits, never another writer's |
| Search | `/` and `?` with live preview and highlighting, where to land (`/word/e`, `/word/+1`), and one search after another (`/a/;/b`); `n N`; `*` `#`, on a word or on what is selected; `:noh` |
| Commands | `:s/a/b/g` with ranges (`%`, `1,5`, `'<,'>`), `:s/a//gn` to count, and the last one again (`&`, `g&`, `:s`, `:&&`); `:d`, `:e`, `:w`, `:q`, `:qa`, `:<line>`; cut short as in Neovim (`:nohl`, `:del`) |
| Windows | `Ctrl-W v` and `:vs` split, `:vs name` with another note; `Ctrl-W w`, `Ctrl-W Ctrl-W`, `Ctrl-W p` and `Ctrl-W W` go to the other pane, `Ctrl-W h` `l` (or the arrows, or `t` `b`) to the left and right one, `1 Ctrl-W w` to the first; `Ctrl-W c` and `:clo` close the pane, `Ctrl-W q` is `:q`, `Ctrl-W o` and `:on` close the other; `:bd` closes the note's tab |

Where it differs from Neovim on purpose:

- Space opens the quick-action menu instead of moving right.
- Enter on a link follows it.
- Yanks and deletes go to the system clipboard, and `p` pastes from it.
- `p` over a selection keeps the register, as Neovim's `P` does: what was
  pasted can be pasted again.
- Marks and the last selection (`gv`, `'<`, `'>`) stay on the text they were
  put on when it moves along its line; Neovim keeps them in their column.
- Searches ignore case unless the pattern has an uppercase letter
  (`smartcase`); `\c` and `\C` force it either way.
- In a list, Enter, `o`, `O`, Tab and Shift-Tab work on list items.
- A note with front matter opens with the cursor on the line below it.
- While suggestions are showing, Tab takes one and Down/Up choose among them.
- With something selected, Backspace deletes it, as Delete does.
- `]d` and `[d` go between the problems found in a note's code, as they go
  between diagnostics in Neovim.
- Only the cursor's line is shown as written; the rest of a selection stays
  as it reads.
- There are two panes at most, and they are side by side. `Ctrl-W s` and
  `:sp` split as `Ctrl-W v` and `:vs` do; and a split where there are two
  panes already closes the one without the keys first.
- A tab is a note that is open, not an arrangement of windows. There is one
  row of tabs, and `gt`, `gT` and `:bn` show another of them in the pane
  that has the keys. `:q` closes that pane, and the tab only when there is
  one pane. So do `:clo` and `Ctrl-W c`, except that they leave the last
  pane of the last tab alone, as they leave Neovim's last window.
- Ctrl-O and Ctrl-I go by one list of places for the window, whichever pane
  each was in; Neovim keeps a list for each window.
- A pane that the keys leave is left in Normal mode, and what was selected
  in it is selected no longer, also where both panes show the one note
  (Neovim carries a selection across two windows of one buffer).

Not there yet: block selection (Ctrl-V), macros, `gj`/`gk` on wrapped lines
(they move by whole lines), and confirming each substitution (`:s/a/b/c`
is refused rather than done unasked). Of windows: more than two, one above
another, resizing them and moving them about (`Ctrl-W x`, `r`, `H`, `<`,
`=`), and `:new`. And each note has its own search, named registers and
`.`, where Neovim has one of each for every buffer: `n` in a pane repeats
the last search made in that pane's note. (One note in two panes is one
note, and has them once.)

`folio-gui --plain` types directly instead of using modes: Ctrl-Z / Ctrl-Y to
undo and redo, Ctrl-F to search in the note, Ctrl-P to find a note, Ctrl-Space
for the menu, Ctrl-S to write to disk, Ctrl-W to close a tab. Panes are in
the menu there (`Ctrl-Space w`): split, the other pane, close pane.

Mouse: click to place the cursor, drag to select, tick a checkbox, click
anything in the side panel, a list or the menu; click in the other pane to
give it the keys; click a page of a Typst note to go to where it was
written; right-click a misspelled word for other spellings, and anywhere
else for the menu; wheel to scroll; drop a picture to put it in the note.

## In a terminal

`folio tui` is folio in the terminal it is typed in, instead of in a window.
It is the same program underneath, on the same vault and the same daemon:
everything under [Using the window](#using-the-window) holds, key for key.
The Space menu, the lists, the settings, the side panel, two panes, agents
and running code are all there, and a terminal and a window can have one
vault open at once, as any two writers can.

```sh
folio tui                      # the vault that was open last, where it was left
folio tui ~/notes              # a folder, as a vault
folio tui ~/notes/today.md     # a note in the vault it is in
folio-tui --plain              # typing without modes, as in the window
```

**A note is shown as the window shows it, laid out in cells.** Headings
are bold in their colour, emphasis is emphasis, links show their text,
tasks have boxes, tables are in columns, code has the colours of its
language, labels are chips, and the line the cursor is on is as it is
written. Lines are broken at the width there is. Line numbers, selections,
what a search found, what is misspelled and what is wrong in code are
marked as they are in the window. The cursor is the terminal's own: a
block in Normal mode, a bar where what is typed goes, and a line under the
character that typing over replaces.

**The pointer works too,** where the terminal reports it: a click puts the
cursor, a drag selects, a second click takes a word and a third a line;
tabs, lists, the menu, the side panel and an agent's answers can be
clicked; and the wheel moves what it is over. What is pasted into the
terminal goes in as text, wherever the typing is.

**Colours are the vault's theme.** They are written as they are where the
terminal takes any colour (it says so in `COLORTERM`), and otherwise as
the nearest of 256, or of 16. `--colours true|256|16` says which.

**Math and pictures are shown by the best means the terminal has,** which
it is asked for when folio starts:

- the **kitty graphics protocol** (kitty, Ghostty, WezTerm, Konsole): a
  picture is given to the terminal once and put where it is wanted;
- else **sixel** (foot, mlterm, xterm as a VT340, Windows Terminal from
  1.22): the same pictures, each in 256 colours at most;
- else **half blocks**, two pixels to a cell, which any terminal that has
  colours can show. A picture, and a block of math or of Typst, are drawn
  that way, large. Math within a line would make its line five rows tall,
  and is left as it is written.

`--graphics kitty|sixel|blocks|none` says which instead of asking
(`folio tui --graphics sixel`); `none` shows everything as it is written.
Math within a line has as many cells as its picture is wide, and as few
rows as hold it; a block has rows of its own. The size of a cell in pixels
is asked of the terminal, and taken to be 10 by 20 where it will not say
(`--cell 9x18` says). A picture part-way off the screen is cut at the
edge, and one that a list or the menu comes up over is taken off until
that has gone.

**Keys.** A terminal that has the kitty keyboard protocol is asked to use
it, and then every key is told from every other. Without it some keys are
one key, as they are to any program in a terminal: Ctrl-I is Tab, Ctrl-M
is Enter, Ctrl-[ is Esc, and Shift is not told with Ctrl. On Windows the
console hands the keys over itself, each with what is held down.

Whatever way it ends (`:q`, the terminal closed, a failure), the terminal
is given back as it was found: its own screen, cursor and colours. What it
has to warn of meanwhile is added to `folio.log` beside the list of
vaults, there being nowhere on the screen for it.

What is not there yet is under [Known limits](#known-limits).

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
  agents and other devices are all just more replicas, so they are one
  problem solved once.
- **Other machines are replicas reached through a relay.** A synced vault
  has a room on its relay: a log that the vault's machines add to and read.
  A daemon keeps count of the version of each note that the relay is known
  to have, and sends whatever a note has beyond that, as an update for its
  CRDT, sealed. What it hears it merges in as it merges any other writer's
  updates. Which note is at which path is a CRDT too and travels the same
  way, which is why a rename on one machine and an edit on another both
  hold. Nothing depends on order, or on arriving once: a machine that was
  away asks for the log after the last entry it took in, and one that was
  killed asks again for a little it already had.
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
| `folio-sync` | Sync between machines, as far as it knows nothing of a vault: the relay, a vault's key and what is derived from it, sealing and opening, the pairing code, and a device's link to its relay. |
| `folio-daemon` | The single thread that owns the vault, the socket server, the filesystem watcher, and what keeps a synced vault in step with its relay. Also what pairs a vault with a relay (start, join, stop), which the command line and the window both call. |
| `folio-editor` | The editor core: modes, motions, operators, search, undo, lists and checkboxes, on a note replica. No UI, so it is tested by feeding it keystrokes. |
| `folio-typst` | Typst inside folio: the compiler with fonts, files and packages wired up, LaTeX math converted to Typst, pieces and pages turned into pictures, and the background renderer that remembers them. |
| `folio-app` | The application without a screen: tabs and panes, the picker, the Space menu, following links, going back, labels, daily notes and capture, the side panel's contents, how each line of Markdown is shown, running code, spelling, suggestions, the settings, the conversation with an agent (and the Agent Client Protocol under it), themes, a vault's own commands, and asking whether what a vault names to be run is allowed. Also tested by keystrokes, against a real daemon. |
| `folio-gui` | The window: winit, wgpu and glyphon. Lays out what `folio-app` describes, draws it, turns input into key presses. |
| `folio-tui` | The same in a terminal: crossterm. Lays out what `folio-app` describes in a grid of cells, writes the cells that changed, and shows pictures by the kitty graphics protocol, as sixels, or with half blocks. |
| `folio-cli` | The `folio` binary: runs the daemon, acts as a client, and serves the vault to agents over MCP. |

The terminal frontend replaces only `folio-gui`.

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

- Two panes at most, side by side, in equal halves: none above another,
  and no dragging the line between them. The side panel, the status line
  and the lists (headings, backlinks, labels) are of the note in the pane
  that has the keys.
- While the window is split, the pages of a `.typ` note are not shown.
- In a window with less than 480 pixels of room for the note (before the
  display's scaling), only the pane that has the keys is shown; the other
  is still there, and `Ctrl-W w` shows it.
- The window's own frame is for Windows; elsewhere the system's is used.
  Its button for making the window larger does not offer Windows 11's snap
  layouts when the pointer rests on it (dragging the window to an edge of
  the screen still snaps it there).
- A setting that is yours (see above) is changed for every vault, and a
  window that is already open, on another vault or on the same one, has it
  the next time it is opened, not at once.
- The themes that come with folio are made from the palettes they are
  named for, fitted to folio's own parts: they are not those projects' own
  work, and differ from an editor's version of them in places.
- In the plain keymap text is selected with the mouse only, not with Shift
  and the arrow keys. Dragging past the edge of the window does not scroll.
- Renaming a heading does not rewrite the links that name it.
- A link is written again when what it leads to moves through folio (the
  window, the command line, an agent). A file moved behind folio's back, in
  a file manager, takes no links with it.
- A folder named `assets` holds pictures and is not listed as a folder of
  notes. A folder left empty when its last note moves out stays until it is
  deleted. Notes are listed by name; there is no other order to choose.
- Notes cannot be dragged between folders in the side panel.
- The side panel is for the pointer; it cannot be moved through with the
  keyboard (the lists do that job), and its sections cannot be folded,
  though its folders can.
- The labels a vault keeps that no note has are a file of its own
  (`.folio/labels.json`), which sync does not carry: made on one machine,
  such a label is on the others once a note there has it.
- Icons are plain characters; no icon font is bundled.
- The interface itself (panel, lists, status line) stays in the built-in
  typeface; only the note's text follows the font settings. A theme sets
  colours, not the colours of labels, and nothing but colours.
- Only the Space menu's keys can be changed. The editing keys are Vim's, or
  the plain keymap's, as they come.
- A vault's own commands and plugins are programs run as you, with
  everything you can reach: a vault from someone else can bring some. They
  are not used until you have allowed them (see "What a vault runs",
  below), and then they run when their key or name is chosen, never by
  themselves.
- While the cursor is in a piece of math, a picture or a Typst block, its
  picture is shown in a row of its own under it, so the lines below move
  down while it is being edited and back up after.

**Code**

- There is no sandbox: a block runs as you, with everything you can reach.
  It only ever runs when you ask it to.
- Where there is no Jupyter kernel for them, Python, JavaScript (Node) and
  the shell (bash) keep what one block defines for the next, and every
  other language starts afresh with each block.
- A page of output is the HTML a kernel showed, and nothing else: what in
  such a page needs a notebook around it (widgets that talk to the kernel,
  some plots) does not work in it, in the note or in the browser. What the
  block printed stays above the page as text. Mathematics a kernel sends
  as LaTeX is shown as its text.
- A page in the note is a window of the system's over folio's own drawing.
  So it is out of sight, with its room left empty, while a menu, a list,
  the settings or suggestions are over it; its corners are square; it is
  not in a picture drawn with `--screenshot`; and its text is not found by
  `/`, nor selected or copied with the note's keys. At most six pages are
  kept alive at once: one scrolled a long way off, in a note with many, is
  loaded again when it is come back to, as it first was.
- The keys are a page's only when it is asked (`Space r i`). A click in a
  page works, but a field in it that is clicked is not typed in until the
  page has the keys; and while it has them no key of folio's does anything
  but Ctrl-\ Ctrl-N.
- A page may use the network, and loads what it asks for: a plot that
  fetches its library from the web shows nothing without a connection.
- On Linux a page is in the note under X11 only. A window under Wayland
  has nowhere to put a web view that is not its own toolkit's, so there
  output is as it is with the setting off: text in the note, and the page
  in the browser. Started with `WAYLAND_DISPLAY=` empty, the window runs
  under XWayland and has its pages. The pages in the note have been run on
  Windows only: for Linux the code is checked against GTK's and WebKit's
  types and not yet run, and on macOS it is the same code as on Windows,
  not yet built.
- A kernel is told to leave off in the way it says it is to be. A kernel
  for Python on Windows does not hear that while it is waiting in the
  system (one long `time.sleep`, something read from the network): such a
  block is stopped by ending the kernel, after five seconds, and what it
  had defined is lost. Jupyter's own programs cannot interrupt it there
  either.
- A kernel draws its figures its own way: matplotlib in a kernel makes them
  half the size that folio's own Python session does, unless it is told
  otherwise (`%config InlineBackend.figure_format = 'retina'` in a block
  makes them the same).
- In a kernel, what a block's own threads print after the block has
  finished is not shown, `input()` is not answered, and there is no
  `FOLIO_OUT`: a picture is shown by showing it. A kernel is spoken to over
  the machine's own network address, with every message signed, and nothing
  is encrypted.
- In JavaScript a name declared at the top of a block (`const`, `let`,
  `class`, at the start of a line) can be declared again, so that a block
  can be run twice; `await` at the top of a block is not understood.
- One block runs at a time in a note. More than 200 lines of output are cut
  down to the first and last hundred, while the block runs as when it has
  finished. Output is shown as it reaches folio: a program that holds on to
  what it prints until it has a good deal of it, as many do when they are
  not printing to a terminal, is shown when it lets go. Pictures are shown
  when the block has finished.
- Compiled languages (C, Rust, Java) are not run.
- Output that is only shown is not part of the note, so it cannot be
  scrolled through line by line or selected: at most sixteen lines of it
  are shown, and it scrolls away with its block. Keep the output in the
  note to have all of it.
- Checking finds what can be found by reading: it does not know what a
  name was given by a block that has since been deleted, by `exec`, or by
  `from x import *` (after which no name is called undefined). A block
  that will not parse says only that, not what else is wrong in it. Only
  Python and JavaScript are checked, the second only for whether it parses.
- What is in an imported thing is found by importing it, in a Python kept
  for the purpose, and only for modules that came with Python or were
  installed: a script of your own beside the note is never imported to
  look inside it. Nothing is known of what a value is (`df.` offers
  nothing), since that would mean running the code.

**Writing help**

- Spell check is English only, with no grammar checking, and does not check
  `.typ` notes.
- Suggestions cover LaTeX commands, note names, labels, code languages,
  names in code and Typst's functions; not Typst's own math names, and not
  words.
- Correcting while typing is English only, and does not touch a word it has
  any doubt about: most misspellings are still left to `z=`.
- A picture is saved as it is pasted; there is no resizing or cropping, and
  pictures on the web are not fetched.

**Rendering**

- Markdown is read a line at a time. That covers headings, emphasis, code,
  links, lists, tasks, quotations, rules, fenced code and front matter, but
  not footnotes, or emphasis that runs across a line break.
- A table is kept as wide as the text: a cell with more in it than its
  column has room for is cut short there, with a mark that it was, and is
  all to be seen when the cursor is on its row. Characters twice as wide
  as a letter (Chinese, Japanese, emoji) are set, in a table, at the size
  at which they are exactly two wide: a little larger or smaller than they
  are elsewhere. The row being edited is not in line with the others.
- Math within a line goes on to the next row whole when it does not fit
  at the end of one. A formula wider than the text itself is set smaller,
  to fit.
- A list item or quotation that wraps continues at the left edge rather than
  under its own text.
- Code is coloured by its words, not parsed: a word of the language used as
  a name is coloured as the word, and what is inside a string that looks
  like code is left alone but what looks like a string inside a comment is
  a comment. Languages not listed are shown in one colour.
- Math in a heading is set at the size of body text.
- The view starts where a line starts or part-way down one, but the cursor
  is on a line or it is not: with the wheel, the cursor is put on a line
  that is wholly in view, and a row taller than the window (a very tall
  picture) leaves it where it was.
- One vault at a time in a window. Going to another closes this one's
  tabs, ends its agents' sessions, and stops any code it was running.
- The dialog for choosing a vault's folder is the system's, asked for
  through a program the system has for it (PowerShell on Windows, `zenity`
  or `kdialog` on Linux, `osascript` on a Mac): where there is none,
  nothing happens, and the path can be typed.
- Pictures beside names in menus and lists are characters of a Nerd Font,
  and are shown only where one is installed. folio does not come with one.

**Typst**

- LaTeX math is converted to Typst before it is typeset. Common LaTeX works
  (fractions, sums, matrices, cases, aligned equations, the usual symbols);
  rarer commands and packages may not, and an unknown command is reported as
  an unknown variable.
- Only packages of the registry's own namespace (`@preview/...`) are
  fetched; one of any other namespace has to be on the machine, where the
  Typst command line keeps them. A fetch that failed is not tried again for
  half a minute, and then only when what wants the package is typeset
  again: a document as it is typed in, a block in a note when it is changed
  (or when fetching is switched off and on). A fetch cannot be stopped, and
  there is no saying how far along it is. A proxy is used if the usual
  environment variables name one.
- The preview has no zoom. A click on a page leads to the note's own text
  only: what a package put there, or a file the note includes, leads
  nowhere, and nor does a link or a reference, which is not followed
  either. The pages follow the cursor to where the stretch of text it is in
  begins, which for a long line of the source may be a line or two above
  where the cursor's own words are on the page.
- A PDF is written as Typst writes one unasked: every page, with no choice
  of PDF standard. A file a PDF reader holds open may not be written over.
- The preview is half the window and only appears when there is room for
  it, and while the window is not split in two.
- Typst source is not syntax-highlighted beyond its headings.
- The first build takes a long while: the compiler is a large dependency.
- One bundled monospace face (JetBrains Mono, with bold and italic); no
  proportional font for prose. Characters it lacks fall back to system fonts.

**Agents**

- The agent panel has been run against a stand-in agent that speaks the
  protocol, not yet against Claude Code or Gemini themselves.
- The programs an agent started are ended with it when its session is
  ended, the window is closed, or another vault is gone to; and by a guard
  that stands by for it (`folio guard`) if the window is killed. Where the
  `folio` program is not beside the window's, there is no guard.
- An agent has no terminal through folio, and is shown no pictures. Math
  in what it says is taken to be LaTeX.
- An agent's models and options are those it says it has, in the way the
  protocol has for saying so (or the way it had before); one that says
  nothing has nothing to choose.
- A conversation is kept whole, in one file that is written again as it
  grows; nothing cuts a long one short. Conversations that were put away
  are files in `.folio/talks/kept`, and nothing in the window lists them.
- A session is taken up again only where the agent says it can do that
  (`session/load`). What the agent says over while it does is not shown:
  the conversation is shown as folio kept it.
- The panel shows one conversation at a time. What the other agents are
  doing is a word each in the list of them, and a line on the status line
  when one asks leave.
- An agent that needs signing in has to be signed in once in a terminal,
  with its own program: folio cannot do it from the panel.
- What another writer changed can be put back only until the note is
  changed again: after that it is part of the note, to be edited, or gone
  back past in the note's history.
- What others changed is listed from when this window opened the vault.
  What an agent did while no window was open is in each note's history,
  and nothing lists it. A change made in the very second the window opened
  is taken to have been there already.
- In a note opened from that list, what is marked is one stretch: from the
  first character they changed to the last, with whatever is between.
- Starting Claude Code this way fetches its adapter with `npx`, which needs
  Node and, the first time, the network.

**Terminal**

- Nothing can be selected in the terminal, or copied out of it; and the
  mouse is not reported to programs that ask for it. A click gives the pane
  the keys, and the wheel goes back through what has scrolled away (in a
  program that has the whole screen, which has nothing above it, the wheel
  is sent as the arrow keys).
- One terminal, along the bottom, a third of the window tall: it cannot be
  made taller, moved, or split. What was on it is not kept when the window
  closes, and the shell is not started again where it was left.
- Making the window narrower cuts what is on the terminal's screen to the
  new width: lines are not wrapped again, and what was cut does not come
  back when the window is made wider. (What a program draws afresh, as a
  shell does its prompt, is drawn at the new width.)
- Text is plain, bold, dim, italic, underlined or turned round, in any
  colour. What is struck through or blinking is shown without that, the
  cursor is always a block, and a program cannot name the window or ring a
  bell.
- A character the note's typeface has not got comes from another, and is
  set at the size at which it fits its cell or its two cells: smaller or
  larger than its neighbours.
- Keys are sent as xterm sends them, so what has no such form is sent
  without what it has not: Ctrl-Shift with a letter is Ctrl with it, and
  Ctrl-Enter is Enter. F11 is the window's own there as anywhere.
- Where folio itself was started with Ctrl-C switched off (`start /b` does
  that on Windows), programs in the terminal do not hear Ctrl-C either.
- The shell is named in the settings file; it has no row in the list of
  settings.
- It has been run on Windows only. On Linux and macOS it is the same code
  on the system's own pseudo-terminals, and has not been tried.

**Sync**

- Nothing lists the machines of a vault, or says which are connected. The
  window starts, joins and stops, shows the pairing code and says how
  things stand, and no more.
- What a machine is called on the others is said when a vault is started
  or joined, and is not changed afterwards short of stopping and joining
  again. The window asks it in the list that a vault which is not synced
  has, and remembers it until it is closed; `folio sync` takes it as
  `--name`.
- A vault joined in a folder from the window is gone to when it has been
  fetched only if no key was typed in the window meanwhile; a click, or
  the wheel, does not count as having gone on working. Closing the window
  first ends the wait and not the join: the folder has the key, and goes
  on fetching when it is next opened.
- The relay is run from the command line (`folio relay`), not from the
  window.
- The link to the relay is plain TCP; folio has no TLS of its own. What
  that shows, and how to hide it, is under [Sync](#sync).
- A machine cannot be taken out of a vault, and a vault's key cannot be
  changed, short of stopping everywhere and starting again with a new key.
- The relay's log only grows; nothing makes it shorter. A vault that fills
  its room on the relay stops sending, and `folio sync status` says the
  room is full, until the relay is given a larger `--room-limit`.
- A change to a note, or a linked file, that is larger than the relay
  takes in one piece is not carried, and nothing splits it.
- Linked files are found by Markdown links and by paths in double quotes.
  A file nothing links to is not carried. Nor is one being deleted,
  renamed or moved: when a folder of notes moves, its pictures are sent
  again from where they are now, and the other machines keep the old ones
  too.
- Two notes made apart at one path are both kept, one under another name;
  folio does not offer to make one note of them, and links to the one that
  was renamed still lead to the one that kept the name.
- A machine that joins after a note was deleted does not have that note in
  its trash.
- Deleting is carried like everything else: a folder emptied by mistake
  empties the others, and the notes are then in each machine's trash.
- While the relay is out of reach, every note with something to send is
  held in memory; and starting a synced vault reads what is saved of every
  note, to see what there is to send.
- A relay has no accounts: whoever can reach it can keep a vault of their
  own on it, up to its `--max-rooms`.
- It has been run between folders on one Windows machine, in the tests
  and by hand; not yet between two machines, nor on Linux or macOS.

**In a terminal** (`folio tui`)

- There is no terminal in a pane (`Space w t`): one is in a terminal
  already, and the status line says so.
- A page of output is not shown in a terminal: it is its link under the
  block, and `Space r o` opens it in the browser.
- A `.typ` note is shown as it is written, without its pages. `Space n e`
  still writes its PDF; what is wrong in it is not marked.
- Text is one size: a heading is bold and in its colour, not larger. The
  typeface, the size of the text, the whole screen and the gliding of the
  view are the terminal's affair, and those settings do nothing here. The
  view moves by rows.
- Math in what an agent says is shown as it is written, and so is math
  within a line where pictures are half blocks. With half blocks a block
  of math that is wider than the text is shown as written too, since made
  small enough to fit it could not be read.
- Sixel has 256 colours to a picture: a photograph is shown in the nearest
  of them, in bands. A picture is as many pixels as it is, whatever the
  terminal's scaling.
- What the terminal can do is asked once, when folio starts: after its
  text is made larger or smaller, pictures are the size they were until
  folio is started again (kitty fits them to their cells meanwhile).
  Inside tmux or screen the terminal's answers do not come through, and
  pictures are half blocks unless `--graphics` says otherwise.
- On Windows the console stands between folio and the terminal, and
  answers for it. It does not say how large a cell is, so 10 by 20 is
  assumed unless `--cell` says; and it says that sixels are drawn only
  where it draws them itself. In a terminal that draws them and is not
  said to, `--graphics sixel` has them drawn.
- A character two cells wide is taken to be as wide as Unicode says, which
  not every terminal agrees with for every character. A table counts its
  columns the window's way, which for some pictures that are characters is
  a cell out.
- The pointer shows nothing by moving: rows are not marked as it passes
  over them. Nothing can be dropped on a terminal, and a picture is pasted
  with `p`, not with the terminal's own paste.
- On Windows what is pasted with the terminal's own paste arrives as keys
  typed, a line break and all: paste with `p`, which reads the clipboard,
  or while typing.
- Over a network (ssh) there is no clipboard to reach: what is yanked
  stays in folio's own registers.
- It has been run on Windows only, under the system's pseudo-console with
  half blocks. The kitty and sixel paths are checked by their encoders and
  by frames written to files, and have not been looked at in kitty, foot
  or Windows Terminal themselves; on Linux and macOS it is the same code
  and has not been tried.

**What a vault runs**

What is asked about is what a vault's settings and plugins name to be run.
That is not everything a folder of notes from someone else can do:

- What is allowed is the commands as they are written, not the programs
  they name. A script that an allowed command runs, or a program that came
  with a plugin, can be changed afterwards (by whoever shares the vault, or
  by another machine of a vault that is synced), and is then run as it is,
  unasked.
- Code in a note is not something a vault asks to run. It runs when you run
  it, or when its note is opened if you have switched that on, as you, and
  whoever wrote it: nothing asks about it.
- Code is looked over with no key pressed, by a Python that reads none of
  the files beside the note as modules. Code that you run is run in the
  note's folder, as a script there would be: a file there called what a
  module is called (`json.py`) is then what `import json` loads.
- An agent that folio comes with is started in your own folder, not the
  vault's, and is told that the vault is what it works on. What the agent's
  own program then reads in the vault for itself (settings of its own that
  a project can have, say) is not something folio looks at.
- A page of output that is linked under a block of code (`[output](...)`)
  is shown in the note when the note is opened, where pages are shown in
  the note. It is HTML from the vault: it runs its scripts and may use the
  network, in a view that has that one file and nothing else of the disk.
  "Output in the note" in the settings switches that off.
- A vault that comes with `.folio/sync.json` is synced through the relay
  that file names, from when it is opened.
- A theme of the vault's own, where it is the one chosen, sets the colours
  of everything, the list that asks among it.
- What a vault asks is looked at when it is opened, when a setting is
  changed, and before anything of its own is listed or started. Between
  those, what was allowed goes on being what is used (by what looks code
  over as it is typed, for one), though the vault's file has been changed.
- An answer is for a folder by its path, written in full. The same folder
  reached by another path (through a link to it, say) is asked about again.
- The list is set out for rows of sixty characters. A window or a terminal
  too narrow for those (under about seventy-five columns) cuts them short.
- Where no folder can be found to keep your settings in, an answer holds
  for as long as the vault is open, and is asked for again the next time.

**Vault**

- Search is literal text, one hit per line, and reads every file each time.
  Fine for thousands of notes; a real index comes later.
- Backlinks and search see a note's text as of its last write to disk, which
  is at most a moment behind (asking for them forces a write first).
- Every client session is a new replica id, so a note's version vector grows
  over time. Needs a reuse or compaction scheme before heavy use.
- Open notes stay in memory, and startup reads every note file to check it.
- A window finds the vault's daemon again when the one it had goes away,
  and runs one itself if there is none. The command line does not: a
  command that loses its daemon fails.
- Other writers' cursors are not shown.

## Roadmap

1. **Done** - vault engine, daemon, CLI.
2. **Done** - window and modal editor.
3. **Done** - links and backlinks, search across notes, tabs, two panes
   side by side, picker, Space menu.
4. **Done** - rendered Markdown, labels, side panel, smart lists, daily notes
   and capture.
5. **Done** - Typst: math and Typst blocks typeset in place, LaTeX math
   converted, `.typ` notes with a live preview beside them, packages
   fetched, PDF export, and a click on a page leading to its source.
6. **Done** - code blocks: running them in Jupyter kernels, by a Python
   session or by a plain command; output shown as it is printed, and with
   its pictures written into the note or only shown; what a block shows as
   HTML alive under it, in a web view; pictures in notes; line numbers,
   spell check and correction, suggestions in prose, math and code; code
   checked as it is written; folders, presets and pages for notes and
   settings.
7. **Done** - agents: the vault as an MCP server; an agent panel over the
   Agent Client Protocol, with the vault's tools handed to the agent; what
   another writer changed marked and put back, in notes that are open and
   in notes that are not; conversations that are kept; several agents at
   once; a terminal in a pane of the window; windows that outlive the
   daemon they were using.
8. **Done** - sync: a relay you run yourself, machines paired by a code,
   and everything encrypted on the machines with a key the relay never
   has; notes, where they are, and the files they link to, kept in step.
9. **Done** - terminal frontend: the same daemon, editor core and
   application layer in a terminal, with pictures by kitty's protocol, by
   sixel or as half blocks.

## Development

```sh
cargo test --workspace -j 3
cargo clippy --workspace --all-targets -j 3
```

The same is run on GitHub for every change to `main` and every pull
request, on Linux and on Windows, with `cargo fmt --check`
(`.github/workflows/ci.yml`). macOS is checked only when it is asked for,
from the Actions page.

To check rendering without opening a window, draw one frame to a PNG, after
typing some keys if you like:

```sh
folio-gui --screenshot out.png --keys "3jvee" some-note.md
folio-gui --screenshot out.png --live --keys "<Space>" vault/some-note.md
```

The first works on a copy of the note in memory. `--live` opens the real vault
session, so tabs, pickers and the menu can be drawn, and the keys are really
typed into the vault: use a scratch vault. Either way the frame waits for its
math and pages to be typeset, and is drawn as the window would draw it: on
Windows, with the window's own bar across the top (`--system-frame` leaves
that off). Set `FOLIO_CONFIG_DIR` to a scratch folder for any such run that
should not touch your own list of vaults, or the size your window was left
at.

The terminal frontend has the same, with no terminal: a frame is laid out
in cells and written down three ways.

```sh
folio-tui --dump out --size 100x30 --keys "3jvee" some-note.md
folio-tui --dump out --live --keys "<Space>" --graphics sixel vault/some-note.md
```

`out.txt` is the characters of the grid, a line to a row; `out.ansi` is
what a terminal would have been written to show the frame, pictures and
all; and `out.png` is a picture of the grid, each cell its background with
its character drawn on it. `--graphics`, `--colours` and `--cell` say what
kind of terminal the frame is for.

To see what a piece of math or Typst comes out as, without the window:

```sh
cargo run -p folio-typst --example typeset -- out.png latex 'E = mc^2'
```

If a build dies with no error message, the machine ran out of memory compiling
dependencies in parallel; add `-j 3`.

## License

MIT or Apache-2.0, at your option.
