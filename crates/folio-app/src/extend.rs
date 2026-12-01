//! Making folio do more: commands of a vault's own.
//!
//! A command is a program, in whatever language, that is run when it is
//! asked for. It can be given the note, or what is selected in it, on its
//! standard input; and what it prints can be said on the status line, put
//! in at the cursor, put in place of what it was given, or added to the end
//! of the note. It is told where it is by its environment:
//!
//! - `FOLIO_VAULT`: the vault's folder
//! - `FOLIO_NOTE`: the note being shown, as a path in the vault
//! - `FOLIO_NOTE_FILE`: the same note, as a file
//! - `FOLIO_LINE`: the line the cursor is on, counting from one
//!
//! A command that needs more than that can use the `folio` command line, or
//! the vault's tools over MCP: it is then one more writer of the vault, as
//! a window is.
//!
//! Commands are written down in the vault's settings, under `commands`; or
//! come in a plugin, which is a folder in `.folio/plugins` with a
//! `plugin.json` that lists them, and whatever programs they run beside it:
//!
//! ```json
//! { "commands": [
//!     { "name": "Count words", "key": "W", "run": "python count.py",
//!       "input": "note", "output": "message" } ] }
//! ```
//!
//! A command has the Space-menu key it asks for, and is in the list of all
//! commands. Which key does what can be changed in the settings, under
//! `keys`, for these and for the commands that come with folio.
//!
//! A vault may have come from someone else, and these are programs it
//! names: none of them is listed or run until whoever is at the machine has
//! allowed what the vault asks to run (see [`crate::trust`]).

use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
};

use folio_core::SIDECAR_DIR;
use serde::{Deserialize, Serialize};

/// A command of a vault's own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Custom {
    /// What it is called, in the menu and in the list of commands.
    pub name: String,
    /// The key that runs it from the Space menu, if it is to have one.
    pub key: String,
    /// The program to run, and what it is given: `python scripts/tidy.py`.
    pub run: String,
    /// What the program gets on its standard input: `none`; `selection`,
    /// which is the lines selected, or the cursor's line if none are; or
    /// `note`, which is all of it.
    pub input: String,
    /// What is done with what it prints: `message`, said on the status
    /// line; `insert`, put in at the cursor; `replace`, put in place of
    /// what it was given; `append`, added to the end of the note.
    pub output: String,
    /// The folder of the plugin it came in, which is where its program is
    /// looked for and run. One from the settings runs in the vault.
    #[serde(skip)]
    pub folder: Option<PathBuf>,
}

impl Default for Custom {
    fn default() -> Self {
        Custom {
            name: String::new(),
            key: String::new(),
            run: String::new(),
            input: "none".to_owned(),
            output: "message".to_owned(),
            folder: None,
        }
    }
}

/// What a plugin's `plugin.json` says.
#[derive(Deserialize, Default)]
#[serde(default)]
struct Plugin {
    commands: Vec<Custom>,
}

/// The commands of every plugin a vault has, in the order of the plugins'
/// names. A plugin that cannot be read has none.
pub fn plugins(root: &Path) -> Vec<Custom> {
    let folder = root.join(SIDECAR_DIR).join("plugins");
    let mut folders: Vec<PathBuf> = std::fs::read_dir(folder)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    folders.retain(|folder| folder.is_dir());
    folders.sort();
    let mut commands = Vec::new();
    for folder in folders {
        let said = std::fs::read_to_string(folder.join("plugin.json")).unwrap_or_default();
        let plugin: Plugin = serde_json::from_str(&said).unwrap_or_default();
        for mut command in plugin.commands {
            if command.name.is_empty() || command.run.is_empty() {
                continue;
            }
            command.folder = Some(folder.clone());
            commands.push(command);
        }
    }
    commands
}

/// The words of a command line. A stretch in quotation marks is one word,
/// spaces and all.
pub(crate) fn words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let (mut quote, mut any) = (None, false);
    for c in line.chars() {
        match quote {
            Some(open) if c == open => quote = None,
            Some(_) => word.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                any = true;
            }
            None if c.is_whitespace() => {
                if any || !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                any = false;
            }
            None => word.push(c),
        }
    }
    if any || !word.is_empty() {
        words.push(word);
    }
    words
}

/// How running a command came out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    /// What it printed; or, if it failed, what it had to say about that.
    pub text: String,
    pub ok: bool,
}

/// Run a command to its end, and take what it prints. This waits; it is for
/// a thread of its own.
pub fn run(command: &Custom, root: &Path, note: &str, line: usize, input: Option<&str>) -> Ran {
    let failed = |text: String| Ran { text, ok: false };
    let mut words = words(&command.run).into_iter();
    let Some(program) = words.next() else {
        return failed(format!("{} has nothing to run", command.name));
    };
    let args: Vec<String> = words.collect();
    let folder = command.folder.as_deref().unwrap_or(root);
    // A program that comes with the plugin is the one meant.
    let beside = folder.join(&program);
    let program = match beside.is_file() {
        true => beside.to_string_lossy().into_owned(),
        false => program,
    };
    // On Windows a script installed as a command has to be asked for by its
    // whole name.
    let names: &[&str] = if cfg!(windows) && Path::new(&program).extension().is_none() {
        &["", ".exe", ".cmd", ".bat"]
    } else {
        &[""]
    };
    let mut started = Err(std::io::Error::from(std::io::ErrorKind::NotFound));
    for ending in names {
        started = crate::run::quiet(&format!("{program}{ending}"))
            .args(&args)
            .current_dir(folder)
            .env("FOLIO_VAULT", root)
            .env("FOLIO_NOTE", note)
            .env("FOLIO_NOTE_FILE", root.join(note))
            .env("FOLIO_LINE", (line + 1).to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let missing = |e: &std::io::Error| e.kind() == std::io::ErrorKind::NotFound;
        if !started.as_ref().is_err_and(missing) {
            break;
        }
    }
    let mut child = match started {
        Ok(child) => child,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return failed(format!(
                "{program} was not found: is it installed, and on the PATH?"
            ));
        }
        Err(e) => return failed(format!("Could not start {program}: {e}")),
    };
    // It is given its input and has that closed, so that it knows it has
    // all of it; from another thread, so that a program that prints a great
    // deal before it has read everything is not left waiting.
    let stdin = child.stdin.take();
    let given = input.unwrap_or("").to_owned();
    let feeding = std::thread::spawn(move || {
        if let Some(mut stdin) = stdin {
            let _ = stdin.write_all(given.as_bytes());
        }
    });
    let mut complaint = String::new();
    let stderr = child.stderr.take();
    let complaining = std::thread::spawn(move || {
        if let Some(mut stderr) = stderr {
            let _ = stderr.read_to_string(&mut complaint);
        }
        complaint
    });
    let mut printed = Vec::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout.read_to_end(&mut printed);
    }
    let _ = feeding.join();
    let complaint = complaining.join().unwrap_or_default();
    let ok = child.wait().is_ok_and(|status| status.success());
    let text = String::from_utf8_lossy(&printed).replace("\r\n", "\n");
    match ok {
        true => Ran { text, ok },
        false => {
            let said = complaint.lines().rev().find(|line| !line.trim().is_empty());
            let why = said.unwrap_or("it did not say why").trim().to_owned();
            failed(format!("{} failed: {why}", command.name))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_line_is_taken_apart_into_words() {
        assert_eq!(
            words("python count.py --all"),
            ["python", "count.py", "--all"]
        );
        assert_eq!(
            words("  sed 's/a b/c/'  \"my file.md\" '' "),
            ["sed", "s/a b/c/", "my file.md", ""]
        );
        assert!(words("   ").is_empty());
    }

    #[test]
    fn a_vault_has_the_commands_of_its_plugins() {
        let vault = tempfile::tempdir().unwrap();
        let root = vault.path();
        assert!(plugins(root).is_empty());
        let plugin = root.join(".folio/plugins/counting");
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::write(
            plugin.join("plugin.json"),
            r#"{ "name": "Counting", "commands": [
                { "name": "Count words", "key": "W", "run": "python count.py", "input": "note" },
                { "name": "No program" } ] }"#,
        )
        .unwrap();
        std::fs::create_dir_all(root.join(".folio/plugins/broken")).unwrap();
        std::fs::write(root.join(".folio/plugins/broken/plugin.json"), "{").unwrap();
        let found = plugins(root);
        assert_eq!(found.len(), 1, "only what can be run");
        let count = &found[0];
        assert_eq!(
            (count.name.as_str(), count.key.as_str()),
            ("Count words", "W")
        );
        // What is not said is as usual: nothing given, the answer said.
        assert_eq!(
            (count.input.as_str(), count.output.as_str()),
            ("note", "message")
        );
        assert_eq!(count.folder.as_deref(), Some(plugin.as_path()));
    }
}
