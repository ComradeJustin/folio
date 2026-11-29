//! Talking to an agent: the client side of the Agent Client Protocol.
//!
//! An agent (Claude Code, Gemini, anything that speaks the protocol) is a
//! program started here, spoken to in JSON-RPC, a message to a line, over
//! its standard input and output. It is told the vault it is working in and
//! given the vault's own tools (`folio mcp`), so that what it writes goes
//! through the vault's daemon like anyone else's writing: it shows in the
//! window as it happens, merges with what is being typed, and is in each
//! note's history under the agent's name.
//!
//! What the agent says, does and asks comes back as [`Event`]s, read on a
//! thread of its own. Nothing here draws anything or knows what a note is:
//! the workspace keeps the conversation, answers what the agent asks of the
//! vault, and puts to the user what is theirs to decide.

use std::{
    collections::{HashMap, VecDeque},
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, ChildStdin, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The version of the protocol spoken here.
const PROTOCOL: u64 = 1;

/// An agent that can be started: what to call it, and the command that
/// starts it speaking the protocol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spec {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
}

impl Spec {
    /// The agents folio knows how to start without being told.
    pub fn known() -> Vec<Spec> {
        let spec = |name: &str, command: &str, args: &[&str]| Spec {
            name: name.to_owned(),
            command: command.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        };
        vec![
            spec(
                "Claude Code",
                "npx",
                &["-y", "@zed-industries/claude-code-acp"],
            ),
            spec("Gemini", "gemini", &["--experimental-acp"]),
        ]
    }
}

/// One of the answers an agent offers when it asks leave to do something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub name: String,
    /// `allow_once`, `allow_always`, `reject_once` or `reject_always`.
    pub kind: String,
}

/// What is known of a tool an agent is using, as far as an update says:
/// what is not said is as it was.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ToolUpdate {
    pub id: String,
    pub title: Option<String>,
    /// `read`, `edit`, `delete`, `move`, `search`, `execute`, `think`,
    /// `fetch` or `other`.
    pub kind: Option<String>,
    /// `pending`, `in_progress`, `completed` or `failed`.
    pub status: Option<String>,
    /// The files it has to do with.
    pub paths: Vec<String>,
}

/// Something an agent said, did or asked.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// It is ready to be talked to. What it calls itself, if it said.
    Ready(Option<String>),
    /// More of what it is saying.
    Text(String),
    /// More of what it is thinking.
    Thought(String),
    Tool(ToolUpdate),
    /// What it means to do, a step at a time, each with how far it has got:
    /// `pending`, `in_progress` or `completed`.
    Plan(Vec<(String, String)>),
    /// It asks leave to do something. `request` is what to answer.
    Permission {
        request: Value,
        title: String,
        choices: Vec<Choice>,
    },
    /// It asks for the text of a file: from `line` (counting from one) if
    /// given, and at most `limit` lines.
    Read {
        request: Value,
        path: String,
        line: Option<usize>,
        limit: Option<usize>,
    },
    /// It asks for a file to be written.
    Write {
        request: Value,
        path: String,
        content: String,
    },
    /// It has finished answering: why it stopped (`end_turn`, `cancelled`,
    /// and so on).
    Done(String),
    /// Something went wrong that it, or folio, has to say.
    Failed(String),
    /// It has gone: what it last said for itself, if anything.
    Exited(String),
}

/// What was asked of the agent, to know what its answer is an answer to.
enum Asked {
    /// The session to ask for once it has said hello.
    Hello {
        session: Value,
    },
    Session,
    Prompt,
}

struct Link {
    stdin: Mutex<Option<ChildStdin>>,
    session: Mutex<Option<String>>,
    /// What the agent calls itself, once it has said.
    name: Mutex<Option<String>>,
    next: AtomicU64,
    asked: Mutex<HashMap<u64, Asked>>,
    events: Mutex<Sender<Event>>,
    waker: Arc<dyn Fn() + Send + Sync>,
    /// The last of what it wrote for the log: said when it goes, as the
    /// likeliest reason why.
    said: Mutex<VecDeque<String>>,
}

impl Link {
    fn emit(&self, event: Event) {
        let sent = self.events.lock().unwrap().send(event);
        if sent.is_ok() {
            (self.waker)();
        }
    }

    /// Send a message. Returns whether there was anything to send it to.
    fn send(&self, message: &Value) -> bool {
        let mut stdin = self.stdin.lock().unwrap();
        let Some(pipe) = stdin.as_mut() else {
            return false;
        };
        let sent = writeln!(pipe, "{message}").and_then(|()| pipe.flush());
        if sent.is_err() {
            *stdin = None;
        }
        sent.is_ok()
    }

    fn request(&self, method: &str, params: Value, asked: Asked) -> bool {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        self.asked.lock().unwrap().insert(id, asked);
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
    }

    /// The agent answered something it was asked.
    fn answered(&self, id: u64, message: &Value) {
        let Some(asked) = self.asked.lock().unwrap().remove(&id) else {
            return;
        };
        let error = message.get("error").filter(|error| !error.is_null());
        let why = error.map(|error| {
            let said = error["message"].as_str().unwrap_or("it did not say why");
            match error["data"].as_str() {
                Some(more) => format!("{said}: {more}"),
                None => said.to_owned(),
            }
        });
        let result = &message["result"];
        match (asked, why) {
            (Asked::Hello { .. }, Some(why)) => {
                self.emit(Event::Failed(format!("The agent would not start: {why}")))
            }
            (Asked::Hello { session }, None) => {
                if result["protocolVersion"].as_u64() != Some(PROTOCOL) {
                    let theirs = &result["protocolVersion"];
                    return self.emit(Event::Failed(format!(
                        "The agent speaks version {theirs} of the protocol, and folio version {PROTOCOL}"
                    )));
                }
                let info = &result["agentInfo"];
                let name = info["title"].as_str().or(info["name"].as_str());
                *self.name.lock().unwrap() = name.map(str::to_owned);
                self.request("session/new", session, Asked::Session);
            }
            (Asked::Session, Some(why)) => self.emit(Event::Failed(format!(
                "The agent would not open a session: {why}. If it needs signing in, run it once in a terminal and sign in there."
            ))),
            (Asked::Session, None) => match result["sessionId"].as_str() {
                Some(id) => {
                    *self.session.lock().unwrap() = Some(id.to_owned());
                    let name = self.name.lock().unwrap().clone();
                    self.emit(Event::Ready(name));
                }
                None => self.emit(Event::Failed(
                    "The agent opened a session without saying which".to_owned(),
                )),
            },
            (Asked::Prompt, Some(why)) => self.emit(Event::Failed(why)),
            (Asked::Prompt, None) => {
                let stop = result["stopReason"].as_str().unwrap_or("end_turn");
                self.emit(Event::Done(stop.to_owned()));
            }
        }
    }

    /// The agent told of something, without asking anything.
    fn told(&self, method: &str, params: &Value) {
        if method != "session/update" {
            return;
        }
        let update = &params["update"];
        let event = match update["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => Some(Event::Text(shown(&update["content"]))),
            Some("agent_thought_chunk") => Some(Event::Thought(shown(&update["content"]))),
            Some("tool_call" | "tool_call_update") => Some(Event::Tool(tool(update))),
            Some("plan") => {
                let steps = update["entries"].as_array().into_iter().flatten();
                let text = |step: &Value, key: &str| step[key].as_str().unwrap_or("").to_owned();
                Some(Event::Plan(
                    steps
                        .map(|step| (text(step, "content"), text(step, "status")))
                        .collect(),
                ))
            }
            // What it says of its modes, commands and usage is not shown.
            _ => None,
        };
        if let Some(event) = event {
            self.emit(event);
        }
    }

    /// The agent asked for something.
    fn asked(&self, method: &str, id: Value, params: &Value) {
        let text = |key: &str| params[key].as_str().unwrap_or("").to_owned();
        let number = |key: &str| params[key].as_u64().map(|number| number as usize);
        match method {
            "session/request_permission" => {
                let call = tool(&params["toolCall"]);
                let options = params["options"].as_array().into_iter().flatten();
                let choices = options.map(|option| Choice {
                    id: option["optionId"].as_str().unwrap_or("").to_owned(),
                    name: option["name"].as_str().unwrap_or("").to_owned(),
                    kind: option["kind"].as_str().unwrap_or("").to_owned(),
                });
                self.emit(Event::Permission {
                    request: id,
                    title: call.title.unwrap_or_else(|| "use a tool".to_owned()),
                    choices: choices.collect(),
                });
            }
            "fs/read_text_file" => self.emit(Event::Read {
                request: id,
                path: text("path"),
                line: number("line"),
                limit: number("limit"),
            }),
            "fs/write_text_file" => self.emit(Event::Write {
                request: id,
                path: text("path"),
                content: text("content"),
            }),
            _ => {
                let error =
                    json!({ "code": -32601, "message": format!("folio does not do {method}") });
                self.send(&json!({ "jsonrpc": "2.0", "id": id, "error": error }));
            }
        }
    }
}

/// What a block of content has to show, as text.
fn shown(content: &Value) -> String {
    match content["type"].as_str() {
        Some("text") => content["text"].as_str().unwrap_or("").to_owned(),
        Some("resource_link") => content["uri"].as_str().unwrap_or("a file").to_owned(),
        Some(kind) => format!("[{kind}]"),
        None => String::new(),
    }
}

/// What an update says of a tool.
fn tool(update: &Value) -> ToolUpdate {
    let text = |key: &str| update[key].as_str().map(str::to_owned);
    let mut paths: Vec<String> = Vec::new();
    let mut note = |path: Option<&str>| {
        if let Some(path) = path.filter(|path| !paths.iter().any(|known| known == path)) {
            paths.push(path.to_owned());
        }
    };
    for place in update["locations"].as_array().into_iter().flatten() {
        note(place["path"].as_str());
    }
    for part in update["content"].as_array().into_iter().flatten() {
        if part["type"] == "diff" {
            note(part["path"].as_str());
        }
    }
    ToolUpdate {
        id: text("toolCallId").unwrap_or_default(),
        title: text("title"),
        kind: text("kind"),
        status: text("status"),
        paths,
    }
}

/// An agent that has been started.
pub struct Agent {
    link: Arc<Link>,
    child: Arc<Mutex<Option<Child>>>,
    events: Receiver<Event>,
}

/// A server of tools to hand an agent: its name, the program, and what the
/// program is given.
pub struct Tools {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
}

impl Agent {
    /// Start an agent to work in `folder`, with `tools` to hand it. `waker`
    /// is called, from another thread, whenever there is an [`Event`] to
    /// take. An agent that cannot be started says so as its first event.
    pub fn start(
        spec: &Spec,
        folder: &Path,
        tools: Option<Tools>,
        waker: Arc<dyn Fn() + Send + Sync>,
    ) -> Agent {
        let (events, taken) = channel();
        let link = Arc::new(Link {
            stdin: Mutex::new(None),
            session: Mutex::new(None),
            name: Mutex::new(None),
            next: AtomicU64::new(1),
            asked: Mutex::new(HashMap::new()),
            events: Mutex::new(events),
            waker,
            said: Mutex::new(VecDeque::new()),
        });
        let child = Arc::new(Mutex::new(None));
        let agent = Agent {
            link: link.clone(),
            child: child.clone(),
            events: taken,
        };

        // On Windows a command installed by npm is a script, which has to
        // be asked for by its whole name.
        let names: &[&str] = if cfg!(windows) && Path::new(&spec.command).extension().is_none() {
            &["", ".exe", ".cmd", ".bat"]
        } else {
            &[""]
        };
        let mut started = Err(std::io::Error::from(std::io::ErrorKind::NotFound));
        for ending in names {
            started = crate::run::quiet(&format!("{}{ending}", spec.command))
                .args(&spec.args)
                .current_dir(folder)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn();
            let missing = |e: &std::io::Error| e.kind() == std::io::ErrorKind::NotFound;
            if !started.as_ref().is_err_and(missing) {
                break;
            }
        }
        let mut process = match started {
            Ok(process) => process,
            Err(e) => {
                let why = match e.kind() {
                    std::io::ErrorKind::NotFound => format!(
                        "{} was not found: is {} installed, and on the PATH?",
                        spec.command, spec.name
                    ),
                    _ => format!("Could not start {}: {e}", spec.command),
                };
                link.emit(Event::Failed(why));
                return agent;
            }
        };
        *link.stdin.lock().unwrap() = process.stdin.take();
        let (stdout, stderr) = (process.stdout.take(), process.stderr.take());
        *child.lock().unwrap() = Some(process);

        // What it writes for the log is kept, a little of it.
        if let Some(stderr) = stderr {
            let link = link.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    let mut said = link.said.lock().unwrap();
                    said.push_back(line);
                    if said.len() > 12 {
                        said.pop_front();
                    }
                }
            });
        }
        if let Some(stdout) = stdout {
            let link = link.clone();
            std::thread::spawn(move || read(&link, stdout));
        }

        let servers: Vec<Value> = tools
            .into_iter()
            .map(|tools| {
                json!({ "name": tools.name, "command": tools.command, "args": tools.args, "env": [] })
            })
            .collect();
        let session = json!({ "cwd": folder.to_string_lossy(), "mcpServers": servers });
        let hello = json!({
            "protocolVersion": PROTOCOL,
            "clientCapabilities": {
                "fs": { "readTextFile": true, "writeTextFile": true },
                "terminal": false,
            },
            "clientInfo": { "name": "folio", "title": "folio", "version": env!("CARGO_PKG_VERSION") },
        });
        link.request("initialize", hello, Asked::Hello { session });
        agent
    }

    /// What the agent has said, done and asked since the last call.
    pub fn take(&self) -> Vec<Event> {
        self.events.try_iter().collect()
    }

    /// Whether a session is open: whether it can be talked to yet.
    pub fn is_ready(&self) -> bool {
        self.link.session.lock().unwrap().is_some()
    }

    /// Say something to the agent: text, and anything else the protocol has
    /// a block for. Returns whether it was there to be told.
    pub fn prompt(&self, blocks: Vec<Value>) -> bool {
        let Some(session) = self.link.session.lock().unwrap().clone() else {
            return false;
        };
        let params = json!({ "sessionId": session, "prompt": blocks });
        self.link.request("session/prompt", params, Asked::Prompt)
    }

    /// Ask the agent to stop what it is doing. It says when it has.
    pub fn cancel(&self) {
        if let Some(session) = self.link.session.lock().unwrap().clone() {
            let params = json!({ "sessionId": session });
            self.link
                .send(&json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": params }));
        }
    }

    /// Answer something the agent asked.
    pub fn respond(&self, request: &Value, result: Value) {
        self.link
            .send(&json!({ "jsonrpc": "2.0", "id": request, "result": result }));
    }

    /// Say that what the agent asked for could not be done.
    pub fn refuse(&self, request: &Value, why: &str) {
        let error = json!({ "code": -32000, "message": why });
        self.link
            .send(&json!({ "jsonrpc": "2.0", "id": request, "error": error }));
    }

    /// Answer a request for leave: with one of the choices it offered, or
    /// with nothing, which is to say the question was dropped.
    pub fn decide(&self, request: &Value, choice: Option<&str>) {
        let outcome = match choice {
            Some(id) => json!({ "outcome": "selected", "optionId": id }),
            None => json!({ "outcome": "cancelled" }),
        };
        self.respond(request, json!({ "outcome": outcome }));
    }

    /// End it.
    pub fn stop(&self) {
        *self.link.stdin.lock().unwrap() = None;
        if let Some(mut child) = self.child.lock().unwrap().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Read what the agent writes until it stops writing.
fn read(link: &Link, stdout: impl Read) {
    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        // Anything that is not a message is not for us.
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").filter(|id| !id.is_null());
        match (method, id) {
            (Some(method), Some(id)) => link.asked(method, id.clone(), &message["params"]),
            (Some(method), None) => link.told(method, &message["params"]),
            (None, Some(id)) => {
                if let Some(id) = id.as_u64() {
                    link.answered(id, &message);
                }
            }
            (None, None) => {}
        }
    }
    *link.stdin.lock().unwrap() = None;
    *link.session.lock().unwrap() = None;
    let said: Vec<String> = link.said.lock().unwrap().iter().cloned().collect();
    link.emit(Event::Exited(said.join("\n")));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_an_update_says_of_a_tool_is_read() {
        let update = json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_1",
            "title": "Edit plan.md",
            "kind": "edit",
            "status": "pending",
            "locations": [{ "path": "/v/plan.md", "line": 3 }],
            "content": [
                { "type": "diff", "path": "/v/plan.md", "oldText": "a", "newText": "b" },
                { "type": "diff", "path": "/v/other.md", "oldText": null, "newText": "c" },
                { "type": "content", "content": { "type": "text", "text": "done" } },
            ],
        });
        let read = tool(&update);
        assert_eq!(
            (
                read.id.as_str(),
                read.title.as_deref(),
                read.kind.as_deref()
            ),
            ("call_1", Some("Edit plan.md"), Some("edit"))
        );
        assert_eq!(read.status.as_deref(), Some("pending"));
        assert_eq!(read.paths, ["/v/plan.md", "/v/other.md"]);

        // A later word on the same tool says only what has changed.
        let later = tool(&json!({ "toolCallId": "call_1", "status": "completed" }));
        assert_eq!(
            (later.title, later.status.as_deref()),
            (None, Some("completed"))
        );

        assert_eq!(shown(&json!({ "type": "text", "text": "hello" })), "hello");
        assert_eq!(shown(&json!({ "type": "image", "data": "..." })), "[image]");
    }

    #[test]
    fn the_agents_that_are_known_have_commands() {
        let known = Spec::known();
        assert!(known.len() >= 2);
        assert!(
            known
                .iter()
                .all(|spec| !spec.command.is_empty() && !spec.name.is_empty())
        );
    }
}
