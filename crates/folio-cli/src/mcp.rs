//! MCP over newline-delimited JSON-RPC on stdin and stdout.

use std::{path::PathBuf, sync::LazyLock, time::Duration};

use anyhow::{Context, anyhow, bail};
use folio_core::NotePath;
use folio_daemon::{Daemon, Options};
use folio_ipc::{Client, IpcError, Note};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// The versions of the protocol this server speaks, the newest first.
const VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "Use vault-relative paths. Edits merge with other writers and are recorded under your name. Use edit_note for exact replacements and append_to_note to add a line.";
static TOOLS: LazyLock<Vec<Value>> = LazyLock::new(tools);

struct Server {
    root: PathBuf,
    actor: Option<String>,
    client: Option<Client>,
    note: Option<Note>,
    /// Present when this process owns the daemon.
    daemon: Option<Daemon>,
}

/// Serve the vault at `root` until standard input closes.
pub async fn serve(root: PathBuf, actor: Option<String>) -> anyhow::Result<()> {
    let mut server = Server {
        root,
        actor,
        client: None,
        note: None,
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
        let method = message.get("method")?.as_str()?;
        let params = &message["params"];
        let result = match method {
            "initialize" => Ok(self.initialize(params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": &*TOOLS })),
            "tools/call" => self.call(params).await,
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
        if !TOOLS.iter().any(|tool| tool["name"] == name) {
            return Err((-32602, format!("there is no tool {name}")));
        }
        let (text, failed) = match self.run(name, &params["arguments"]).await {
            Ok(text) => (text, false),
            Err(e) => (format!("{e:#}"), true),
        };
        Ok(json!({ "content": [{ "type": "text", "text": text }], "isError": failed }))
    }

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
        self.note = None;
        self.client = Some(client.clone());
        Ok(client)
    }

    async fn open(&mut self, client: &Client, path: &str) -> anyhow::Result<Note> {
        if let Some(note) = &self.note
            && !note.is_removed()
            && note.path() == path
        {
            // Confirm identity and fetch only changes since the last call.
            match note.sync().await {
                Ok(()) if !note.is_removed() && note.path() == path => return Ok(note.clone()),
                Ok(()) => {}
                Err(IpcError::Remote(e)) if e.kind == folio_ipc::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        if let Some(previous) = self.note.take() {
            previous.close().await?;
        }
        let note = client.open(path).await?;
        self.note = Some(note.clone());
        Ok(note)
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
                let note = self.open(&client, text("path")?).await?;
                let written = note.text();
                let positive = |field: &str, default| match arguments.get(field) {
                    None => Ok(default),
                    Some(v) => v
                        .as_u64()
                        .and_then(|n| usize::try_from(n).ok())
                        .filter(|n| *n > 0)
                        .ok_or_else(|| anyhow!("{field} must be a positive integer")),
                };
                let first = positive("start_line", 1)?;
                let limit = positive("max_lines", usize::MAX)?;
                if flag("numbered") {
                    Ok(written
                        .lines()
                        .skip(first - 1)
                        .take(limit)
                        .enumerate()
                        .map(|(i, line)| format!("{:>5}  {line}", first + i))
                        .collect::<Vec<_>>()
                        .join("\n"))
                } else if first == 1 && limit == usize::MAX {
                    Ok(written)
                } else {
                    Ok(written
                        .split_inclusive('\n')
                        .skip(first - 1)
                        .take(limit)
                        .collect())
                }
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
                Ok(format!("Created {path}."))
            }
            "append_to_note" => {
                let note = self.open(&client, text("path")?).await?;
                note.append_line(text("text")?).await?;
                client.flush().await?;
                Ok(format!("Added to the end of {}.", note.path()))
            }
            "edit_note" => {
                let note = self.open(&client, text("path")?).await?;
                let (old, new) = (text("old_text")?, text("new_text")?);
                let count = replace(&note, old, new, flag("replace_all")).await?;
                client.flush().await?;
                Ok(match count {
                    1 => format!("Changed {}.", note.path()),
                    count => format!("Changed {} in {count} places.", note.path()),
                })
            }
            "write_note" => {
                let note = self.open(&client, text("path")?).await?;
                note.set_text(text("text")?).await?;
                client.flush().await?;
                Ok(format!("Wrote {}.", note.path()))
            }
            "move_note" => {
                let (from, to) = (text("from")?, note_path(text("to")?)?);
                let id = self.open(&client, from).await?.id();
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
                let id = self.open(&client, path).await?.id();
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
                let id = self.open(&client, text("path")?).await?.id();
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
                let note = self.open(&client, text("path")?).await?;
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

async fn replace(note: &Note, old: &str, new: &str, everywhere: bool) -> anyhow::Result<usize> {
    if old.is_empty() {
        bail!("old_text is empty: say what to replace, or use append_to_note");
    }
    let count = note.replace_matches(old, new, everywhere).await?;
    match count {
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
    Ok(count)
}

fn tools() -> Vec<Value> {
    let tool = |name: &str, about: &str, takes: Value, needs: &[&str], reads: bool| {
        json!({
            "name": name,
            "description": about,
            "inputSchema": { "type": "object", "properties": takes, "required": needs },
            "annotations": { "readOnlyHint": reads },
        })
    };
    let path = json!({ "type": "string", "description": "Vault-relative note path" });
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
            "Read current note text, optionally by line range.",
            json!({
                "path": path,
                "start_line": { "type": "integer", "minimum": 1, "description": "First line, counting from 1" },
                "max_lines": { "type": "integer", "minimum": 1 },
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
            "Replace an exact match. Multiple matches require replace_all.",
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
            "Move or rename a note and update affected links.",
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
        assert!(!tools.is_empty());
        for tool in &tools {
            let name = tool["name"].as_str().unwrap();
            assert!(
                tool["description"]
                    .as_str()
                    .is_some_and(|about| !about.trim().is_empty()),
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
