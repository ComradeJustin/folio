//! Vault commands: external programs, each a [`Custom`], that the user runs
//! from the Space menu or the command list. A command comes from the `commands`
//! setting or from a `plugin.json` in `.folio/plugins`. The environment gives
//! `FOLIO_VAULT`, `FOLIO_NOTE`, `FOLIO_NOTE_FILE` and `FOLIO_LINE`, the
//! one-based cursor line. No command shows or runs before the user allows it in
//! [`crate::trust`].

use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
};

use folio_core::SIDECAR_DIR;
use serde::{Deserialize, Serialize};

/// A vault command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Custom {
    /// Name of the command in the menu and the command list.
    pub name: String,
    /// Space menu key of the command, if it has one.
    pub key: String,
    /// Command line of the program, for example `python scripts/tidy.py`.
    pub run: String,
    /// Standard input of the program: `none`, `selection` or `note`.
    /// `selection` is the selected lines, or the cursor line without a
    /// selection.
    pub input: String,
    /// Use of the program output: `message`, `insert`, `replace` or `append`.
    /// `message` goes to the status line, `insert` to the cursor, `replace`
    /// over the input, `append` to the note end.
    pub output: String,
    /// Plugin folder, where the program is found and runs. A command from the
    /// settings runs in the vault.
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

/// Contents of a plugin's `plugin.json`.
#[derive(Deserialize, Default)]
#[serde(default)]
struct Plugin {
    commands: Vec<Custom>,
}

/// Returns the commands of all plugins of a vault, sorted by plugin folder
/// name. An unreadable plugin gives no commands.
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

/// Splits a command line into words. A quoted part is one word, with its
/// spaces.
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

/// Result of a command run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    /// Text that the command printed, or its error text if it failed.
    pub text: String,
    pub ok: bool,
}

/// Runs a command to its end and returns its output. Blocks until the command
/// stops, so use a separate thread.
pub fn run(command: &Custom, root: &Path, note: &str, line: usize, input: Option<&str>) -> Ran {
    let failed = |text: String| Ran { text, ok: false };
    let mut words = words(&command.run).into_iter();
    let Some(program) = words.next() else {
        return failed(format!("{} has nothing to run", command.name));
    };
    let args: Vec<String> = words.collect();
    let folder = command.folder.as_deref().unwrap_or(root);
    // A program in the plugin folder takes priority over one on the path.
    let beside = folder.join(&program);
    let program = match beside.is_file() {
        true => beside.to_string_lossy().into_owned(),
        false => program,
    };
    // Windows needs the full name of a script that is installed as a command.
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
                "folio cannot find {program}. Make sure that it is installed and on the PATH."
            ));
        }
        Err(e) => return failed(format!("folio cannot start {program}: {e}")),
    };
    // Write and close stdin on another thread, so a program that prints before
    // it reads all input cannot block.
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
            let why = said.unwrap_or("it did not give a reason").trim().to_owned();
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
        assert_eq!(
            (count.input.as_str(), count.output.as_str()),
            ("note", "message")
        );
        assert_eq!(count.folder.as_deref(), Some(plugin.as_path()));
    }
}
