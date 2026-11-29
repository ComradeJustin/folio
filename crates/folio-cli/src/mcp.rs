//! The vault as a Model Context Protocol server: `folio mcp`.
//!
//! An agent that speaks MCP (Claude Code, and most others) is given tools to
//! list, read, search, write, move and delete the notes of a vault. Each
//! tool is an ordinary client of the vault's daemon, as a window is. So what
//! an agent writes shows in an open window as it is written, merges with
//! what is being typed there, and is in the note's history under the
//! agent's name.
//!
//! The protocol is JSON-RPC, a message to a line, on standard input and
//! output. Nothing else is written to standard output.

use std::{path::PathBuf, time::Duration};

use anyhow::{Context, anyhow, bail};
use folio_core::NotePath;
use folio_daemon::{Daemon, Options};
use folio_ipc::{Client, IpcError, Note};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// The versions of the protocol this server speaks, the newest first.
const VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// Said to an agent when it connects: what a vault is, in a few lines.
const INSTRUCTIONS: &str = "\
This is a folio vault: a folder of notes, mostly Markdown (.md) with some Typst (.typ). \
A note is named by its path from the top of the vault, with / between the parts: \
projects/plan.md. Notes link to each other as [[Note name]] or [text](relative/path.md), \
and are labelled with #label in the text or tags: [a, b] in front matter. \
Other people and programs may be editing the same notes at the same moment: edits made \
through these tools merge with theirs, show at once in any window that has the note open, \
and are recorded under your name. Prefer edit_note (replace one stretch of text) or \
append_to_note to write_note (replace the whole note), so that what others are typing is \
not disturbed. Moving a note keeps the links to it working. Deleted notes go to a trash \
and can be restored.";

struct Server {
    root: PathBuf,
    /// The name edits are recorded under, if one was given; otherwise what
    /// the agent calls itself, once it has said.
    actor: Option<String>,
    client: Option<Client>,
    /// The daemon, when nobody else was running one and this server is.
    daemon: Option<Daemon>,
}

/// Serve the vault at `root` until standard input closes.
pub async fn serve(root: PathBuf, actor: Option<String>) -> anyhow::Result<()> {
    let mut server = Server {
        root,
        actor,
        client: None,
        daemon: None,
    };
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut out = tokio::io::stdout();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let answer = match serde_json::from_str::<Value>(&line) {
            Ok(Value::Array(batch)) => {
                let mut answers = Vec::new();
                for message in batch {
                    answers.extend(server.handle(message).await);
                }
                (!answers.is_empty()).then_some(Value::Array(answers))
            }
            Ok(message) => server.handle(message).await,
            Err(e) => Some(failure(
                Value::Null,
                -32700,
                &format!("that is not JSON: {e}"),
            )),
        };
        if let Some(answer) = answer {
            let mut text = serde_json::to_string(&answer)?;
            text.push('\n');
            out.write_all(text.as_bytes()).await?;
            out.flush().await?;
        }
    }
    if let Some(client) = &server.client {
        let _ = client.flush().await;
    }
    if let Some(daemon) = server.daemon.take() {
        daemon.shutdown().await;
    }
    Ok(())
}

fn failure(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

impl Server {
    /// Answer one message. A notification has no answer.
    async fn handle(&mut self, message: Value) -> Option<Value> {
        let id = message.get("id").cloned();
        let method = message.get("method")?.as_str()?.to_owned();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let result = match method.as_str() {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tools() })),
            "tools/call" => self.call(&params).await,
            _ if method.starts_with("notifications/") => return None,
            _ => Err((-32601, format!("there is no method {method}"))),
        };
        let id = id?;
        Some(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, message)) => failure(id, code, &message),
        })
    }

    fn initialize(&mut self, params: &Value) -> Value {
        // What the agent calls itself is the name its edits go under, unless
        // another was asked for.
        let named = params["clientInfo"]["name"].as_str().map(actor_name);
        if self.actor.is_none() {
            self.actor = named.filter(|name| !name.is_empty());
        }
        let asked = params["protocolVersion"].as_str().unwrap_or("");
        let version = match VERSIONS.contains(&asked) {
            true => asked,
            false => VERSIONS[0],
        };
        json!({
            "protocolVersion": version,
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": "folio", "version": env!("CARGO_PKG_VERSION") },
            "instructions": INSTRUCTIONS,
        })
    }

    async fn call(&mut self, params: &Value) -> Result<Value, (i64, String)> {
        let name = params["name"].as_str().unwrap_or("");
        if !tools().iter().any(|tool| tool["name"] == name) {
            return Err((-32602, format!("there is no tool {name}")));
        }
        let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
        // What goes wrong in a tool is told to the agent as the tool's
        // answer, so that it can do something about it.
        let (text, failed) = match self.run(name, &arguments).await {
            Ok(text) => (text, false),
            Err(e) => (format!("{e:#}"), true),
        };
        Ok(json!({ "content": [{ "type": "text", "text": text }], "isError": failed }))
    }

    /// A connection to the vault's daemon: the one there is, or one made
    /// now. If nobody is running a daemon, this server runs one.
    async fn vault(&mut self) -> anyhow::Result<Client> {
        if let Some(client) = self.client.as_ref().filter(|c| c.is_connected()) {
            return Ok(client.clone());
        }
        let actor = self.actor.clone().unwrap_or_else(|| "agent".to_owned());
        let mut tries = 0;
        let client = loop {
            match Client::connect(&self.root, &actor).await {
                Ok(client) => break client,
                Err(IpcError::NotRunning(_)) if tries < 40 => {
                    // Whoever was running it may be on the way out, and not
                    // have let go of the vault yet.
                    match Daemon::start(&self.root, Options::default()) {
                        Ok(daemon) => self.daemon = Some(daemon),
                        Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                    }
                    tries += 1;
                }
                Err(e) => return Err(e).context("could not reach the vault"),
            }
        };
        self.client = Some(client.clone());
        Ok(client)
    }

    async fn run(&mut self, tool: &str, arguments: &Value) -> anyhow::Result<String> {
        let text = |key: &str| -> anyhow::Result<&str> {
            let given = arguments.get(key).and_then(Value::as_str);
            given.ok_or_else(|| anyhow!("{tool} needs \"{key}\""))
        };
        let optional = |key: &str| arguments.get(key).and_then(Value::as_str);
        let flag = |key: &str| arguments.get(key).and_then(Value::as_bool) == Some(true);
        let client = self.vault().await?;
        match tool {
            "list_notes" => {
                let folder = optional("folder").unwrap_or("").trim_matches('/');
                let label = optional("label").map(|label| label.trim_start_matches('#'));
                let mut listed = Vec::new();
                for note in client.overview().await? {
                    let labelled = label.is_none_or(|wanted| {
                        (note.labels.iter()).any(|label| label.eq_ignore_ascii_case(wanted))
                    });
                    if !note.path.is_at_or_under(folder) || !labelled {
                        continue;
                    }
                    let mut line = note.path.to_string();
                    if let Some(title) = note.title.filter(|title| title != note.path.stem()) {
                        line.push_str(&format!("  \u{2014} {title}"));
                    }
                    for label in &note.labels {
                        line.push_str(&format!("  #{label}"));
                    }
                    listed.push(line);
                }
                Ok(match listed.is_empty() {
                    true => "No notes.".to_owned(),
                    false => listed.join("\n"),
                })
            }
            "read_note" => {
                let note = client.open(text("path")?).await?;
                let written = note.text();
                if !flag("numbered") {
                    return Ok(written);
                }
                let lines = written.lines().enumerate();
                let numbered: Vec<String> = lines
                    .map(|(number, line)| format!("{:>5}  {line}", number + 1))
                    .collect();
                Ok(numbered.join("\n"))
            }
            "search_notes" => {
                let limit = arguments.get("limit").and_then(Value::as_u64).unwrap_or(50);
                let hits = client.search(text("query")?, limit.min(500) as u32).await?;
                let found: Vec<String> = hits
                    .iter()
                    .map(|hit| format!("{}:{}: {}", hit.path, hit.line + 1, hit.context))
                    .collect();
                Ok(match found.is_empty() {
                    true => "Nothing found.".to_owned(),
                    false => found.join("\n"),
                })
            }
            "create_note" => {
                let path = note_path(text("path")?)?;
                client.create(&path, text("text")?).await?;
                client.flush().await?;
                Ok(format!("Created {path}."))
            }
            "append_to_note" => {
                let note = client.open(text("path")?).await?;
                let (added, before) = (text("text")?, note.text());
                // On a line of its own, and ending its line.
                let lead = if before.is_empty() || before.ends_with('\n') {
                    ""
                } else {
                    "\n"
                };
                let trail = if added.ends_with('\n') { "" } else { "\n" };
                note.append(&format!("{lead}{added}{trail}")).await?;
                client.flush().await?;
                Ok(format!("Added to the end of {}.", note.path()))
            }
            "edit_note" => {
                let note = client.open(text("path")?).await?;
                let (old, new) = (text("old_text")?, text("new_text")?);
                let count = replace(&note, old, new, flag("replace_all")).await?;
                client.flush().await?;
                Ok(match count {
                    1 => format!("Changed {}.", note.path()),
                    count => format!("Changed {} in {count} places.", note.path()),
                })
            }
            "write_note" => {
                let note = client.open(text("path")?).await?;
                note.set_text(text("text")?).await?;
                client.flush().await?;
                Ok(format!("Wrote {}.", note.path()))
            }
            "move_note" => {
                let (from, to) = (text("from")?, note_path(text("to")?)?);
                let id = client.open(from).await?.id();
                client.rename(id, &to).await?;
                Ok(format!(
                    "Moved {from} to {to}. Links to it, and in it, were written again where they had to be."
                ))
            }
            "move_folder" => {
                let (from, to) = (text("from")?, text("to")?);
                let (from, to) = (from.trim_matches('/'), to.trim_matches('/'));
                let notes = client.rename_folder(from, to).await?;
                Ok(format!("Moved {from} to {to}, with {notes} notes."))
            }
            "delete_note" => {
                let path = text("path")?;
                let id = client.open(path).await?.id();
                client.delete(id).await?;
                Ok(format!(
                    "Deleted {path}. It is in the trash, and can be restored."
                ))
            }
            "list_trash" => {
                let deleted = client.trash().await?;
                let listed: Vec<&str> = deleted.iter().map(|note| note.path.as_str()).collect();
                Ok(match listed.is_empty() {
                    true => "The trash is empty.".to_owned(),
                    false => listed.join("\n"),
                })
            }
            "restore_note" => {
                let path = text("path")?;
                // The one last deleted, if several were at that path.
                let deleted = client.trash().await?;
                let found = deleted.iter().find(|note| note.path == path);
                let found = found.ok_or_else(|| anyhow!("nothing in the trash was at {path}"))?;
                let now = client.restore(found.id).await?;
                Ok(format!("Restored {now}."))
            }
            "backlinks" => {
                let id = client.open(text("path")?).await?.id();
                let links = client.backlinks(id).await?;
                let found: Vec<String> = links
                    .iter()
                    .map(|link| format!("{}:{}: {}", link.path, link.line + 1, link.context))
                    .collect();
                Ok(match found.is_empty() {
                    true => "Nothing links to it.".to_owned(),
                    false => found.join("\n"),
                })
            }
            "list_labels" => {
                let mut counts = std::collections::BTreeMap::<String, usize>::new();
                let notes = client.overview().await?;
                for label in notes.iter().flat_map(|note| &note.labels) {
                    *counts.entry(label.to_lowercase()).or_default() += 1;
                }
                let listed: Vec<String> = counts
                    .iter()
                    .map(|(label, count)| format!("#{label}  {count}"))
                    .collect();
                Ok(match listed.is_empty() {
                    true => "No labels.".to_owned(),
                    false => listed.join("\n"),
                })
            }
            "note_history" => {
                let note = client.open(text("path")?).await?;
                let limit = arguments.get("limit").and_then(Value::as_u64).unwrap_or(20);
                let changes = note.history()?;
                let listed: Vec<String> = changes
                    .iter()
                    .take(limit as usize)
                    .map(|change| {
                        let who = change.actor.as_deref().unwrap_or("?");
                        format!("{}  {who}", crate::format_utc(change.timestamp))
                    })
                    .collect();
                Ok(listed.join("\n"))
            }
            other => bail!("there is no tool {other}"),
        }
    }
}

/// A name to record edits under, from what an agent calls itself.
fn actor_name(given: &str) -> String {
    let kept = given.trim().chars().map(|c| match c {
        c if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') => c.to_ascii_lowercase(),
        _ => '-',
    });
    kept.take(40)
        .collect::<String>()
        .trim_matches('-')
        .to_owned()
}

/// A path for a note, as a tool was given it: a bare name is a Markdown
/// note.
fn note_path(given: &str) -> anyhow::Result<String> {
    let given = given.trim().trim_start_matches("./");
    let named = given.rsplit('/').next().unwrap_or(given);
    let path = match named.contains('.') {
        true => given.to_owned(),
        false => format!("{given}.md"),
    };
    Ok(NotePath::parse(&path)?.to_string())
}

/// Put `new` in place of `old` in a note: where it occurs once, or wherever
/// it occurs if `everywhere`. Each place is changed on its own, so that
/// what others are writing elsewhere in the note is left alone. Returns how
/// many places were changed.
async fn replace(note: &Note, old: &str, new: &str, everywhere: bool) -> anyhow::Result<usize> {
    if old.is_empty() {
        bail!("old_text is empty: say what to replace, or use append_to_note");
    }
    let text = note.text();
    let places: Vec<usize> = text.match_indices(old).map(|(at, _)| at).collect();
    match places.len() {
        0 => bail!(
            "old_text does not occur in {}: read the note again, it may have changed",
            note.path()
        ),
        1 => {}
        count if !everywhere => bail!(
            "old_text occurs {count} times in {}: give more of the text around the place, or set replace_all",
            note.path()
        ),
        _ => {}
    }
    // From the end back, so that the places still to change stay put.
    let length = old.chars().count();
    for at in places.iter().rev() {
        let position = text[..*at].chars().count();
        note.splice(position, length, new).await?;
    }
    Ok(places.len())
}

/// The tools there are, as MCP describes them.
fn tools() -> Vec<Value> {
    let tool = |name: &str, about: &str, takes: Value, needs: &[&str], reads: bool| {
        json!({
            "name": name,
            "description": about,
            "inputSchema": { "type": "object", "properties": takes, "required": needs },
            "annotations": { "readOnlyHint": reads },
        })
    };
    let path = json!({ "type": "string", "description": "The note's path in the vault, such as projects/plan.md" });
    vec![
        tool(
            "list_notes",
            "List the vault's notes, each with its title and labels. Can be narrowed to a folder or to a label.",
            json!({
                "folder": { "type": "string", "description": "Only notes in this folder, or below it" },
                "label": { "type": "string", "description": "Only notes that carry this label" },
            }),
            &[],
            true,
        ),
        tool(
            "read_note",
            "Read a note's text as it is now, including what is being typed in an open window.",
            json!({
                "path": path,
                "numbered": { "type": "boolean", "description": "Number the lines" },
            }),
            &["path"],
            true,
        ),
        tool(
            "search_notes",
            "Search the text of every note. Letter case is ignored unless the query has a capital in it. Gives path:line: text for each line found.",
            json!({
                "query": { "type": "string" },
                "limit": { "type": "integer", "description": "At most this many lines (50 if not given)" },
            }),
            &["query"],
            true,
        ),
        tool(
            "create_note",
            "Create a new note. Fails if there is one at that path already.",
            json!({ "path": path, "text": { "type": "string" } }),
            &["path", "text"],
            false,
        ),
        tool(
            "append_to_note",
            "Add text to the end of a note, on a line of its own.",
            json!({ "path": path, "text": { "type": "string" } }),
            &["path", "text"],
            false,
        ),
        tool(
            "edit_note",
            "Replace one stretch of a note's text with another. old_text must be in the note exactly, and only once unless replace_all is set. The rest of the note is not touched, so this is safe while someone else is typing in it.",
            json!({
                "path": path,
                "old_text": { "type": "string", "description": "The text to replace, exactly as it is in the note" },
                "new_text": { "type": "string", "description": "What to put in its place" },
                "replace_all": { "type": "boolean", "description": "Replace it wherever it occurs" },
            }),
            &["path", "old_text", "new_text"],
            false,
        ),
        tool(
            "write_note",
            "Replace the whole text of a note. Use edit_note or append_to_note where one of them will do.",
            json!({ "path": path, "text": { "type": "string" } }),
            &["path", "text"],
            false,
        ),
        tool(
            "move_note",
            "Move or rename a note. Links to it in other notes, and links in it, are kept working.",
            json!({
                "from": { "type": "string", "description": "Where the note is" },
                "to": { "type": "string", "description": "Where it is to be" },
            }),
            &["from", "to"],
            false,
        ),
        tool(
            "move_folder",
            "Move or rename a folder, with every note and file in it. Links are kept working.",
            json!({ "from": { "type": "string" }, "to": { "type": "string" } }),
            &["from", "to"],
            false,
        ),
        tool(
            "delete_note",
            "Delete a note. It goes to the vault's trash, from which restore_note brings it back.",
            json!({ "path": path }),
            &["path"],
            false,
        ),
        tool(
            "list_trash",
            "List the deleted notes that can be restored, the last deleted first.",
            json!({}),
            &[],
            true,
        ),
        tool(
            "restore_note",
            "Bring a deleted note back, with its history, to where it was.",
            json!({ "path": { "type": "string", "description": "Where the note was when it was deleted" } }),
            &["path"],
            false,
        ),
        tool(
            "backlinks",
            "List the notes that link to a note, with the line each link is on.",
            json!({ "path": path }),
            &["path"],
            true,
        ),
        tool(
            "list_labels",
            "List every label in the vault, with how many notes carry it.",
            json!({}),
            &[],
            true,
        ),
        tool(
            "note_history",
            "Show who changed a note and when, the latest change first.",
            json!({
                "path": path,
                "limit": { "type": "integer", "description": "At most this many changes (20 if not given)" },
            }),
            &["path"],
            true,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_paths_are_made_fit() {
        assert_eq!(actor_name("Claude Code"), "claude-code");
        assert_eq!(actor_name("  gemini/cli (2.0) "), "gemini-cli--2.0");
        assert_eq!(actor_name("***"), "");

        assert_eq!(note_path("projects/plan").unwrap(), "projects/plan.md");
        assert_eq!(note_path("./paper.typ").unwrap(), "paper.typ");
        assert_eq!(note_path("v1.2/notes").unwrap(), "v1.2/notes.md");
        assert!(note_path("../outside.md").is_err());
        assert!(note_path(".folio/settings.json").is_err());
    }

    #[test]
    fn every_tool_says_what_it_is_and_what_it_takes() {
        let tools = tools();
        assert!(tools.len() >= 12);
        for tool in &tools {
            let name = tool["name"].as_str().unwrap();
            assert!(
                tool["description"]
                    .as_str()
                    .is_some_and(|about| about.len() > 20),
                "{name}"
            );
            let takes = tool["inputSchema"]["properties"].as_object().unwrap();
            for needed in tool["inputSchema"]["required"].as_array().unwrap() {
                assert!(
                    takes.contains_key(needed.as_str().unwrap()),
                    "{name}: {needed}"
                );
            }
        }
    }
}
