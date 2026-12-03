# Using folio

## Commands

In Normal mode, Space opens the command menu. In the plain keymap, press Ctrl-Space. To search the command list, press `Space p`.

| | |
|---|---|
| Find or create a note | Press `Space f` or Ctrl-P. Type a few letters. Press Enter. |
| New note from a preset | Press `Space n n`. Select the preset that the note starts from. Then give a name to the note. |
| All notes and folders | Press `Space g`. The list shows one folder at a time. You can open an item or add an item. Ctrl-R renames an item. Ctrl-M moves it. Ctrl-L changes its labels. Del deletes it. Right goes into a folder. Left goes out of the folder. Type to find a note in any folder. |
| This note | Press `Space n`. Then `r` renames the note. `m` moves it. `l` changes its labels. `d` deletes it. With Ctrl, the same letters do the same to any note in the list above. |
| Another vault | Press `Space v`. The list shows the vaults. You can open another vault or make a vault. You can also use a pairing code to join a vault that is on another device. |
| Other devices | Press `Space y`. Then `s` starts to sync this vault through a relay. `n` starts to sync it with its devices on the same network. `j` joins it to a vault with a pairing code. `f` joins a vault in a folder. `c` shows the pairing code of this vault. `x` stops the sync. The Sync row of the settings shows the state of the vault with its relay. Enter on that row lists the same commands. Refer to [Sync](sync.md). |
| What a note was | Press `Space n h`. The list shows the history of the note, with one version in each row. Enter puts a version back in the note. `u` undoes that. |
| Settings | Press `Space ,` or click the gear. The list shows each item that you can switch or select. Type to find a setting. Up and Down select a setting. Enter changes it. Left and Right change it to the value before or the value after. Esc closes the list. |
| Full screen | Press F11 or `Space w f`. |
| Search all notes | Press `Space s`. Enter opens the match. `n` goes to the next match. |
| Talk to an agent | Press `Space a a`. A panel opens next to the note. Enter sends your text. Esc goes back to the note. Ctrl-C stops the agent. `Space a h` hides the panel. `Space a e` stops the session. |
| Another agent | `Space a c` lists the agents. The list shows what each agent does. Enter shows the conversation with an agent. The agent that the panel showed before continues to work. |
| A new conversation | `Space a n` stores the conversation with the agent. It then starts a new conversation. |
| Undo another writer | `Space a u` undoes the last change that an agent, or another writer, made in this note. |
| What others changed | Press `Space a w`. The list shows the notes that other writers changed. Each row shows who changed the note and how long ago. Enter opens a note and marks the change. Ctrl-Z undoes the change and does not open the note. |
| A terminal | Press `Space w t`. A shell opens in a pane along the bottom. The shell gets all keys. Ctrl-\ then Ctrl-N sends the keys to the note again. `Space w t` sends them to the terminal again. Ctrl-\ then Ctrl-W hides the pane. |
| Go to a heading | Press `Space h`. |
| Labels on this note | Press `Space n l`. Enter puts a label on the note or removes it. To make a label, type a new name. |
| Labels of the vault | Press `Space #`. The list shows each label and the number of notes that have it. To make a label that no note has, type a name that is not in the list. Then press Enter. You can give this label to notes later. Enter on a label lists its notes. Ctrl-R renames the label in all its notes. (If you give it the name of another label, the two labels become one.) Del removes the label from all its notes. |
| Today's note | `Space d` opens `daily/YYYY-MM-DD.md` for today. If the note does not exist, folio makes it. |
| Capture a thought | Press `Space c`. Type the text. Press Enter. Folio adds the text to `inbox.md`. You stay in the same place. |
| Tick a checkbox | Press `Space x`, or click the checkbox. On a line without a checkbox, `Space x` adds one. |
| Side panel | Press `Space e`. The panel has buttons for a new note, the notes and the settings. It also has the outline, the labels, the links to this note and all the notes. You can click each of these items. |
| Rendered or source | Press `Space t m`. |
| Typst preview | `Space t v` shows or hides the pages next to a `.typ` note. |
| Export a PDF | `Space n e` writes the PDF of a `.typ` note next to the note. The PDF has the same name. |
| Run code | `Space r r` runs the code block that the cursor is in. `Space r a` runs each block in the note. `Space r s` stops the code. |
| Keep output, or not | `Space r k` changes what folio does with the output of this block. Folio writes the output into the note, or only shows it. |
| Clear output | `Space r c` removes the output of the block that the cursor is in. `Space r x` removes the output of each block of the note. The code stays. `u` puts back the output that was in the note. |
| Start code afresh | The code of a note runs in its Jupyter kernel, or in the session that folio keeps for it. `Space r t` stops this kernel or session. The definitions from the blocks of the note do not stay. The next block that you run starts again. |
| Into the output | `Space r i` sends the keys to the page below the block that the cursor is in. This page is the HTML output of the block (a table, or a plot that you can turn). Ctrl-\ then Ctrl-N sends the keys to the note again. A click on the note does the same. A click in the page always goes to the page. The wheel over the page also always goes to the page. |
| Output in the browser | `Space r o` opens that page in the browser of the system. |
| Problems in code | `Space r p` lists the problems. `]d` goes to the next problem. `[d` goes to the problem before. |
| Line numbers | `Space t n` changes the line numbers in a cycle. The states are on, relative to the cursor, and off. |
| Spell check | `Space t s` switches the spell check on or off. `]s` goes to the next misspelled word. `[s` goes to the previous misspelled word. `z=` shows other spellings. A right-click on the word does the same. `zg` marks the word as a correct word. |
| Suggestions | `Space t a` switches suggestions on or off. While you type, Tab accepts a suggestion. Down/Up (Ctrl-N/Ctrl-P) select a suggestion. Esc removes the suggestions. |
| Autosave | `Space t w` switches autosave on or off. With autosave off, `:w` writes a note (Ctrl-S in the plain keymap). A new note is in the vault only after you write it. `[+]` after the name of a note shows that the note has unwritten text. |
| How to write it | Press `Space ?`. The list shows how to write formats and math. You can search the list. Enter puts the selected item into the note. |
| Follow a link | Press Enter or `gd` on `[[Note]]` or `[text](note.md)`. If the note does not exist, folio creates it. |
| Back / forward | Ctrl-O goes back. Ctrl-I goes forward. They go across notes and across jumps in one note. |
| Backlinks | Press `Space b`. |
| Tabs | Use `gt` `gT`, `3gt`, Ctrl-Tab, `Space 1`-`9`, `Space w n` and `Space w p` to go to another tab. `:q` or `Space q` closes a tab. |
| Two panes | `Ctrl-W v` or `Space w s` splits the window. The window then shows the note two times, side by side. `:vs name` puts another note next to this note. |
| The other pane | `Ctrl-W w` or `Space w o` goes to the other pane. `Ctrl-W h` goes to the left pane. `Ctrl-W l` goes to the right pane. A click on a pane also goes to that pane. |
| Close a pane | `Ctrl-W c`, `:q` or `Space w c` closes the pane that gets the keys. `Ctrl-W o` closes the other pane. |

In a picker, type to filter the list. Press Up/Down (or Ctrl-N/Ctrl-P, Tab) to select an item. Press Enter to accept the item. Press Esc to close the picker.

Write a link as `[[Note name]]` or as ordinary Markdown `[label](relative/path.md)`. Folio finds the note for `[[Note name]]` in any folder of the vault. Folio ignores the case of the name.

## Editing keys

The modal keymap is the same as in Neovim.

| | |
|---|---|
| Move | `h j k l`, `w b e ge` (`W B E`), `0 ^ $ g_`, `gg G`, `H M L`, `{ }`, `%`, `f F t T ; ,`, `+ -`, marks (`ma`, `'a`, `` `a ``, `''`), counts |
| Scroll | Ctrl-D/U/F/B, Ctrl-E/Y, `zz zt zb` |
| Insert | `i a I A o O` insert text. With a count, they type the text that number of times (`3ix`). `R` types over the text that is there. Press Esc, Ctrl-[ or Ctrl-C to go out of Insert mode. Ctrl-W, Ctrl-U, Ctrl-T/D and Ctrl-R *register* are available in Insert mode. |
| Change | `d c y > < gu gU g~` work with any motion or object. To use one of them on lines, type it two times. `x X D C Y s S r J gJ ~` are also available. `.` repeats the last change. |
| Objects | `iw aw`, `ip ap`, quotes and brackets (`ci"`, `da(`) |
| Select | Press `v` or `V`, then an operator. `o` goes to the other end of the selection. `gv` selects the last selection again. |
| Registers | `"a`-`"z` are registers. `"A` appends to a register. `"0` holds the last yanked text. `"_` discards the text. `"+` is the clipboard. |
| Undo | Use `u` and Ctrl-R. Undo changes only your own edits. It never changes the edits of another writer. |
| Search | `/` and `?` search with a live preview and highlighting. You can set where the cursor stops (`/word/e`, `/word/+1`). You can do one search after another (`/a/;/b`). `n N` and `:noh` are also available. `*` `#` work on a word or on the selection. |
| Commands | `:s/a/b/g` works with ranges (`%`, `1,5`, `'<,'>`). `:s/a//gn` counts the matches. `&`, `g&`, `:s` and `:&&` do the last substitution again. `:d`, `:e`, `:e!`, `:w`, `:wa`, `:up`, `:wq`, `:x`, `:q`, `:qa` and `:<line>` are available. `:q!`, `:qa!` and `ZQ` leave even when folio cannot save the text that you wrote. You can shorten commands as in Neovim (`:nohl`, `:del`). |
| Windows | `Ctrl-W v` and `:vs` split the window. `:vs name` splits it with another note. `Ctrl-W w`, `Ctrl-W Ctrl-W`, `Ctrl-W p` and `Ctrl-W W` go to the other pane. `Ctrl-W h` `l` (or the arrows, or `t` `b`) go to the left pane and the right pane. `1 Ctrl-W w` goes to the first pane. `Ctrl-W c` and `:clo` close the pane. `Ctrl-W q` is the same as `:q`. `Ctrl-W o` and `:on` close the other pane. `:bd` closes the tab of the note. |

These are the intentional differences from Neovim:

- Space opens the quick-action menu. It does not move the cursor right.
- Enter on a link follows the link.
- Folio saves notes while you type, approximately a quarter of a second after each edit. Thus there is no unsaved buffer. `:w` writes immediately. `:q` refuses only when a save failed. `:q!` leaves even then.

  With autosave off, the behavior is the same as in Neovim. Folio writes nothing until `:w`. `:q` refuses a note that has changes. `:q!`, `:qa!` and `ZQ` leave and do not write the note. `:wq`, `:x` and `ZZ` write and close. `:e!` goes back to the written text.

  A new note is only in its tab until you write it. Changes from other writers continue to arrive in a note that has unwritten text. Folio keeps these changes when you write the note.
- Yanked text and deleted text go to the system clipboard. To paste, press Ctrl-V in Insert mode or `p` in Normal mode. When you paste a copied image or image file, folio saves it in the vault. Folio then inserts a Markdown image link. Some sources, for example a spreadsheet, copy text together with a picture of the text. Folio pastes such a copy as the text.
- `p` on a selection keeps the register, as `P` does in Neovim. Thus you can paste the same text again.
- Marks and the last selection (`gv`, `'<`, `'>`) stay on their text when the text moves along its line. Neovim keeps them in their column.
- A search ignores case unless the pattern has an uppercase letter (`smartcase`). `\c` and `\C` force one behavior or the other.
- In a list, Enter, `o`, `O`, Tab and Shift-Tab work on list items.
- A note with front matter opens with the cursor on the line below the front matter.
- While folio shows suggestions, Tab accepts a suggestion. Down/Up select a suggestion.
- If there is a selection, Backspace deletes it, as Delete does.
- `]d` and `[d` go between the problems in the code of a note. In Neovim, they go between diagnostics.
- Folio shows only the line of the cursor as source. The other lines of a selection stay rendered.
- There are two panes at most. The panes are side by side. `Ctrl-W s` and `:sp` split as `Ctrl-W v` and `:vs` do. If there are two panes already, a split first closes the pane that does not get the keys.
- A tab is an open note, not an arrangement of windows. There is one row of tabs. `gt`, `gT` and `:bn` show another tab in the pane that gets the keys. `:q` closes that pane, and closes the tab only when there is one pane. `:clo` and `Ctrl-W c` do the same, but they do not close the last pane of the last tab. In Neovim, they also do not close the last window.
- Ctrl-O and Ctrl-I use one list of places for the window. The list has the places from the two panes. Neovim keeps a list for each window.
- When the keys go to the other pane, folio puts the first pane in Normal mode. Folio also cancels the selection in that pane. This also occurs when the two panes show the same note. (Neovim keeps a selection across two windows of one buffer.)

Folio does not have these features yet: block selection, macros, `gj`/`gk` on wrapped lines, and a confirmation of each substitution. `gj`/`gk` move by full lines. Folio refuses `:s/a/b/c` and does not do the substitution without a confirmation.

For panes, these are also not available: more than two panes, one pane above another, a change of size or position (`Ctrl-W x`, `r`, `H`, `<`, `=`), and `:new`.

Each note has its own search, its own named registers and its own `.`. Neovim has one of each for all buffers. Thus `n` in a pane repeats the last search in the note of that pane. (One note in two panes is one note, and has one of each.)

With `folio-gui --plain`, you type directly. There are no modes. Ctrl-Z undoes. Ctrl-Y redoes. Ctrl-F searches in the note. Ctrl-P finds a note.

Ctrl-Space opens the menu. Ctrl-S writes to the disk. Ctrl-W closes a tab. The pane commands are in the menu there (`Ctrl-Space w`): split, the other pane, close pane.

You can use the mouse. Click to put the cursor in a position. Drag to select. Click a checkbox to tick it. Click any item in the side panel, in a list or in the menu. Click in the other pane to send the keys to it.

Click a page of a Typst note to go to its source. Right-click a misspelled word to see other spellings. Right-click in any other place to open the menu. Turn the wheel to scroll. Drop a picture on the note to put it in the note.

## Notes, code, and settings

Write inline math between `$` delimiters. Put display math between lines of `$$`. In Markdown, folio renders fenced `typst` blocks. Open a `.typ` note in the GUI to see a live page preview. Click a page to go to its source. To export a PDF, press `Space n e`.

To run a fenced code block, press `Space r r` inside it. To stop it, press `Space r s`. Folio uses an installed Jupyter kernel if one is available. A block with the `nosave` mark shows its output temporarily. A block with the `save` mark writes its output into the note. You can change the default in the settings.

Code runs as your account in the directory of the note. Your personal “Code run when a note opens” setting can run blocks automatically.

The vault uses `.folio/settings.json` for its settings. Folio also keeps your personal display preferences and execution preferences in your user configuration directory, next to the vault registry. The templates for new notes are Markdown files in `templates/`. A template can contain `{{title}}`, `{{date}}`, and `{{time}}`.

- *Commands.* A vault can have its own commands. A command is a program, in any language, that runs on the note. Each command sets its input: nothing, the selection, or the full note. Each command also sets where its output goes. Folio can show the output on the status line or insert it at the cursor. Folio can also put the output in place of the input or add it to the end.

  The command list (`Space p`) shows these commands with all other commands. A command can also have a key in the Space menu:

  ```json
  { "commands": [
    { "name": "Sort lines", "key": "S", "run": "sort",
      "input": "selection", "output": "replace" }
  ] }
  ```

  Folio gives the vault, the note and the line of the cursor to the program in `FOLIO_VAULT`, `FOLIO_NOTE`, `FOLIO_NOTE_FILE` and `FOLIO_LINE`.
- *Plugins.* A plugin is a folder in `.folio/plugins`. The folder has a `plugin.json` that lists commands in the same way. The folder also has the programs that the commands run. You can copy a plugin from one vault to another vault.
- *Keys.* You can change which key of the Space menu does which command. This applies to the commands of folio and to the commands of the vault: `"keys": { "x": "find-note", "rt": "Sort lines" }`. A key is one character on the menu itself. Or a key is the key of a group and then one character in that group. For this setting, write the name of a command with dashes: `find-note`, `daily-note`, `toggle-checkbox`.

## Agents

To open the agent panel, press `Space a a`. To select an agent, press `Space a c`. Each prompt includes a link to the current note. The panel shows tool calls and permission requests. To answer a request, press `y` or `n`. To stop the current turn, press Ctrl-C.

`Space a m` selects a model. `Space a o` opens the session options of the agent.

Folio uses the `agent` and `agents` fields in the settings to start an ACP-compatible agent. This is an example with a locally installed adapter:

```json
{
  "agent": "My agent",
  "agents": [{ "name": "My agent", "command": "my-acp-adapter", "args": [] }]
}
```

For a standalone MCP client, add `folio` as a stdio server. For Claude Code, run this command one time:

```sh
claude mcp add folio -- folio --vault ~/notes mcp
```

`search_notes` returns the paths and the line numbers of the matches. `read_note` accepts a one-based `start_line` and `max_lines` to read a passage. `edit_note` takes an exact match and a replacement. `edit_note` also takes `replace_all` for multiple matches. `Space a w` lists the changes by other writers.

## Opening a shared vault

Folio asks before it uses the commands, runners, key bindings, or agents that a vault supplies. The approval applies to the command definition. A script that the command runs can change later. Note code, the project configuration of an agent, linked HTML output, and the relay that `.folio/sync.json` specifies have separate effects. When you open a vault from another source, examine these items.

Embedded HTML can run scripts and use the network. Personal settings control if folio embeds HTML and if folio runs code automatically.

## Terminal display

The TUI finds the capabilities of the terminal. It shows images with kitty graphics, sixel, or half blocks. Some terminals report their capabilities incorrectly. For these terminals, the direct binary accepts `--graphics kitty|sixel|blocks|none`, `--colours true|256|16`, and `--cell WxH`.

Embedded HTML, a graphical Typst page preview, and a nested shell pane are GUI features. On Linux, in-note HTML needs X11. Under Wayland, open the page in a browser.

## Frame capture

To see what folio renders without a window, draw one frame to a PNG. The command can first type some keys:

```sh
folio-gui screenshot out.png --keys "3jvee" some-note.md
folio-gui screenshot out.png --live --keys "<Space>" vault/some-note.md
```

The first command works on a copy of the note in memory. `--live` opens the real vault session. Thus the command can draw tabs, pickers and the menu. The command also types the keys into the real vault. Use a scratch vault with `--live`.

With or without `--live`, the frame waits until folio typesets its math and its pages. The command draws the frame as the window draws it. On Windows, the frame has the bar of the window itself across the top. `--system-frame` removes that bar. Some runs must not change your list of vaults or the last size of your window. For such a run, set `FOLIO_CONFIG_DIR` to a scratch folder.

The terminal frontend has the same function, without a terminal. The command arranges a frame in cells and writes it in three formats.

```sh
folio-tui dump out --size 100x30 --keys "3jvee" some-note.md
folio-tui dump out --live --keys "<Space>" --graphics sixel vault/some-note.md
```

`out.txt` contains the characters of the grid, with one line for each row. `out.ansi` contains the output that folio writes to a terminal to show the frame, with the pictures. `out.png` is a picture of the grid. The picture shows each cell as its background with its character on it. `--graphics`, `--colours` and `--cell` set the type of terminal that the frame is for.

To see the result of a piece of math or Typst without the window, run this command:

```sh
cargo run -p folio-typst --example typeset -- out.png latex 'E = mc^2'
```
