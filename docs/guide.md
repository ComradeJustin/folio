# Using folio

## Commands

In Normal mode, Space opens the command menu. In the plain keymap, use Ctrl-Space. Search the command list with `Space p`.

| | |
|---|---|
| Find or create a note | `Space f` or Ctrl-P, type a few letters, Enter |
| New note from a preset | `Space n n`: choose what it starts from, then name it |
| All notes and folders | `Space g`: a folder at a time. Open, add, rename (Ctrl-R), move (Ctrl-M), label (Ctrl-L) or delete (Del); Right goes into a folder, Left back out; typing finds a note anywhere |
| This note | `Space n`, then `r` rename, `m` move, `l` labels, `d` delete: the letters that, with Ctrl, do the same to any note in the list above |
| Another vault | `Space v`: the vaults there are; open another, make one, or join one that is on another machine by its pairing code |
| Other machines | `Space y`, then `n` start syncing this vault with its machines on the same network, `s` start syncing it through a relay, `j` join it to a vault by a pairing code, `f` join one in a folder, `c` this vault's pairing code, `x` stop. The Sync row of the settings says how the vault stands, and Enter there lists the same. See [Sync](sync.md) |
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
| Autosave | `Space t w` on or off. Off, a note is written with `:w` (Ctrl-S in the plain keymap), and a new note is in the vault only once it is written. `[+]` after the note's name marks what has not been |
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

Links are written `[[Note name]]` (found anywhere in the vault, whatever its
case or folder) or as ordinary Markdown `[label](relative/path.md)`.

## Editing keys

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
| Commands | `:s/a/b/g` with ranges (`%`, `1,5`, `'<,'>`), `:s/a//gn` to count, and the last one again (`&`, `g&`, `:s`, `:&&`); `:d`, `:e`, `:e!`, `:w`, `:wa`, `:up`, `:wq`, `:x`, `:q`, `:qa`, `:<line>`; `:q!`, `:qa!` and `ZQ` leave even when what was written could not be saved; cut short as in Neovim (`:nohl`, `:del`) |
| Windows | `Ctrl-W v` and `:vs` split, `:vs name` with another note; `Ctrl-W w`, `Ctrl-W Ctrl-W`, `Ctrl-W p` and `Ctrl-W W` go to the other pane, `Ctrl-W h` `l` (or the arrows, or `t` `b`) to the left and right one, `1 Ctrl-W w` to the first; `Ctrl-W c` and `:clo` close the pane, `Ctrl-W q` is `:q`, `Ctrl-W o` and `:on` close the other; `:bd` closes the note's tab |

Where it differs from Neovim on purpose:

- Space opens the quick-action menu instead of moving right.
- Enter on a link follows it.
- Notes are saved as you type, about a quarter of a second after each edit, so there is no unsaved buffer. `:w` writes at once. `:q` only objects when a save has failed, and `:q!` leaves anyway. With autosave off this is as in Neovim: nothing is written until `:w`; `:q` refuses a note that has changed, and `:q!`, `:qa!` and `ZQ` leave without writing it; `:wq`, `:x` and `ZZ` write and close; `:e!` goes back to what was written; and a note that is new is only in its tab until it is written. What other writers change in a note still arrives while it is unwritten, and is kept when it is written.
- Yanks and deletes go to the system clipboard. Use Ctrl-V to paste in Insert mode, or `p` in Normal mode. Pasting a copied image file, or an image copied with no text beside it, saves it in the vault and inserts a Markdown image link. Text copied together with a picture of it, as from a spreadsheet, is pasted as the text.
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

Not there yet: block selection, macros, `gj`/`gk` on wrapped lines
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

## Notes, code, and settings

Write inline math between `$` delimiters or put display math between lines of `$$`. Fenced `typst` blocks render in Markdown. Open a `.typ` note in the GUI for a live page preview, click a page to jump to its source, or export a PDF with `Space n e`.

Use `Space r r` inside a fenced code block to run it and `Space r s` to stop it. Folio uses an installed Jupyter kernel when available. A block marked `nosave` displays output temporarily. A block marked `save` writes output into the note. Change the default in settings. Code runs as your account in the note's directory. Your personal “Code run when a note opens” setting can run blocks automatically.

The vault uses `.folio/settings.json` for its settings. Personal display and execution preferences are also kept beside the vault registry in your user configuration directory. New-note templates are Markdown files in `templates/` and support `{{title}}`, `{{date}}`, and `{{time}}`.

- *Commands.* A vault can have commands of its own: programs, in any
  language, run on the note. Each says what it is given (nothing, what is
  selected, or the whole note) and what is done with what it prints (said
  on the status line, put in at the cursor, put in place of what it was
  given, or added to the end). They are listed with every other command
  (`Space p`), and can have a key in the Space menu:

  ```json
  { "commands": [
    { "name": "Sort lines", "key": "S", "run": "sort",
      "input": "selection", "output": "replace" }
  ] }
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

## Agents

Open the agent panel with `Space a a` and choose an agent with `Space a c`. Each prompt includes a link to the current note. The panel shows tool calls and permission requests. Press `y` or `n` to answer, or Ctrl-C to stop the current turn. `Space a m` selects a model and `Space a o` opens the agent's session options.

Folio starts an ACP-compatible agent using the `agent` and `agents` fields in settings. For example, with a locally installed adapter:

```json
{
  "agent": "My agent",
  "agents": [{ "name": "My agent", "command": "my-acp-adapter", "args": [] }]
}
```

For a standalone MCP client, register `folio` as a stdio server. For Claude Code, run this once:

```sh
claude mcp add folio -- folio --vault ~/notes mcp
```

`search_notes` returns matching paths and line numbers. `read_note` accepts a one-based `start_line` and `max_lines` for reading a passage. `edit_note` takes an exact match and replacement, with `replace_all` for multiple matches. `Space a w` lists changes by other writers.

## Opening a shared vault

Folio asks before enabling commands, runners, key bindings, or agents supplied by a vault. Approval covers the command definition. A script invoked by that command can change later. Note code, an agent's own project configuration, linked HTML output, and the relay specified in `.folio/sync.json` have separate effects. Inspect those when opening a vault from another source. Embedded HTML can run scripts and use the network. Personal settings control embedding and automatic code execution.

## Terminal display

The TUI detects terminal capabilities. It displays images using kitty graphics, sixel, or half blocks. For terminals that report their capabilities incorrectly, the direct binary accepts `--graphics kitty|sixel|blocks|none`, `--colours true|256|16`, and `--cell WxH`. Embedded HTML, a graphical Typst page preview, and a nested shell pane are GUI features. On Linux, in-note HTML requires X11. Under Wayland, open the page in a browser.

## Frame capture

To check rendering without opening a window, draw one frame to a PNG, after
typing some keys if you like:

```sh
folio-gui screenshot out.png --keys "3jvee" some-note.md
folio-gui screenshot out.png --live --keys "<Space>" vault/some-note.md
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
folio-tui dump out --size 100x30 --keys "3jvee" some-note.md
folio-tui dump out --live --keys "<Space>" --graphics sixel vault/some-note.md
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
