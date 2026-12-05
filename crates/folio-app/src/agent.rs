//! ACP client over newline-delimited JSON-RPC on stdio. [`Agent`] runs one
//! agent process, and the workspace handles its [`Event`]s. Agents receive the
//! vault tools through MCP.

use std::{
    collections::{HashMap, VecDeque},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const PROTOCOL: u64 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spec {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
}

impl Spec {
    pub fn known() -> Vec<Spec> {
        let spec = |name: &str, command: &str, args: &[&str]| Spec {
            name: name.to_owned(),
            command: command.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        };
        vec![
            spec("Claude Code", "npx", &["-y", CLAUDE_ADAPTER]),
            spec("Gemini", "gemini", &["--experimental-acp"]),
        ]
    }

    /// Replaces retired Claude adapter package names in the saved arguments.
    /// Returns true if an argument changed.
    pub fn renew(&mut self) -> bool {
        let mut changed = false;
        for arg in &mut self.args {
            for old in RETIRED_ADAPTERS {
                let rest = arg.strip_prefix(old);
                if rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('@')) {
                    *arg = CLAUDE_ADAPTER.to_owned();
                    changed = true;
                }
            }
        }
        changed
    }
}

/// npm package of the ACP adapter for Claude Code, fetched by `npx`.
/// `RETIRED_ADAPTERS` holds its old, unmaintained names.
const CLAUDE_ADAPTER: &str = "@agentclientprotocol/claude-agent-acp";
const RETIRED_ADAPTERS: &[&str] = &[
    "@zed-industries/claude-code-acp",
    "@zed-industries/claude-agent-acp",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub name: String,
    /// Choice kind: `allow_once`, `allow_always`, `reject_once` or
    /// `reject_always`.
    pub kind: String,
}

/// A session option that the user can choose, such as the model, the mode or
/// the thought level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setting {
    pub id: String,
    pub name: String,
    /// Option category from the agent: `model`, `mode` or `thought_level`.
    pub category: String,
    pub current: String,
    pub values: Vec<Offer>,
    how: How,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub value: String,
    pub name: String,
    pub about: String,
}

/// Protocol method for a setting: the current method, or one of two older
/// methods that some agents still use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    Option,
    Switch,
    Model,
    Mode,
}

impl Setting {
    pub fn value_name(&self) -> &str {
        let found = self.values.iter().find(|offer| offer.value == self.current);
        found.map_or(self.current.as_str(), |offer| offer.name.as_str())
    }
}

/// Returns the session options from a session open result: config options, and
/// the separate models and modes of older agents.
fn settings(result: &Value) -> Vec<Setting> {
    let text = |value: &Value| value.as_str().unwrap_or("").to_owned();
    let offer = |entry: &Value, value: &str| Offer {
        value: text(&entry[value]),
        name: text(&entry["name"]),
        about: text(&entry["description"]),
    };
    let mut found: Vec<Setting> = Vec::new();
    for option in result["configOptions"].as_array().into_iter().flatten() {
        let switch = option["type"] == "boolean";
        let (current, values) = match switch {
            true => {
                let named = |value: &str, name: &str| Offer {
                    value: value.to_owned(),
                    name: name.to_owned(),
                    about: String::new(),
                };
                let on = option["currentValue"].as_bool().unwrap_or(false);
                (
                    on.to_string(),
                    vec![named("true", "on"), named("false", "off")],
                )
            }
            false => {
                let mut values = Vec::new();
                for entry in option["options"].as_array().into_iter().flatten() {
                    match entry["options"].as_array() {
                        Some(group) => values.extend(group.iter().map(|e| offer(e, "value"))),
                        None => values.push(offer(entry, "value")),
                    }
                }
                (text(&option["currentValue"]), values)
            }
        };
        found.push(Setting {
            id: text(&option["id"]),
            name: text(&option["name"]),
            category: text(&option["category"]),
            current,
            values,
            how: if switch { How::Switch } else { How::Option },
        });
    }
    let has = |found: &[Setting], kind: &str| found.iter().any(|known| known.category == kind);
    let models = &result["models"];
    if models.is_object() && !has(&found, "model") {
        let offered = models["availableModels"].as_array().into_iter().flatten();
        found.insert(
            0,
            Setting {
                id: "model".to_owned(),
                name: "Model".to_owned(),
                category: "model".to_owned(),
                current: text(&models["currentModelId"]),
                values: offered.map(|entry| offer(entry, "modelId")).collect(),
                how: How::Model,
            },
        );
    }
    let modes = &result["modes"];
    if modes.is_object() && !has(&found, "mode") {
        let offered = modes["availableModes"].as_array().into_iter().flatten();
        found.push(Setting {
            id: "mode".to_owned(),
            name: "Mode".to_owned(),
            category: "mode".to_owned(),
            current: text(&modes["currentModeId"]),
            values: offered.map(|entry| offer(entry, "id")).collect(),
            how: How::Mode,
        });
    }
    found.retain(|setting| !setting.id.is_empty() && !setting.values.is_empty());
    found
}

/// Tool call state from one update. A field that the update omits keeps its old
/// value.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ToolUpdate {
    pub id: String,
    pub title: Option<String>,
    /// Tool kind: `read`, `edit`, `delete`, `move`, `search`, `execute`,
    /// `think`, `fetch` or `other`.
    pub kind: Option<String>,
    /// Tool status: `pending`, `in_progress`, `completed` or `failed`.
    pub status: Option<String>,
    /// Files that the tool call concerns.
    pub paths: Vec<String>,
}

/// An event from an agent: output, activity or a request.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Session start, with the agent session ID for a later resume. `resumed`
    /// is true if the agent loaded the requested session.
    Session {
        id: String,
        resumed: bool,
    },
    /// Readiness for input, with the agent name if it gave one.
    Ready(Option<String>),
    /// Next chunk of the agent reply.
    Text(String),
    /// Next chunk of the agent reasoning.
    Thought(String),
    Tool(ToolUpdate),
    /// Agent plan as steps, each with a state: `pending`, `in_progress` or
    /// `completed`.
    Plan(Vec<(String, String)>),
    /// Permission request from the agent. `request` is the message to answer.
    Permission {
        request: Value,
        title: String,
        choices: Vec<Choice>,
    },
    /// Request for the text of a file, from one-based `line` if given, at most
    /// `limit` lines.
    Read {
        request: Value,
        path: String,
        line: Option<usize>,
        limit: Option<usize>,
    },
    /// Request to write a file.
    Write {
        request: Value,
        path: String,
        content: String,
    },
    /// All session options and their values, sent on each change.
    Settings(Vec<Setting>),
    /// End of the agent answer, with the stop reason, such as `end_turn` or
    /// `cancelled`.
    Done(String),
    /// Error to show the user, from the agent or from folio.
    Failed(String),
    /// Agent exit, with its last log output, if any.
    Exited(String),
}

/// An open request to the agent, kept to match the response to it.
enum Asked {
    /// Initialize request: the session request to send next, and the session ID
    /// to resume if the agent supports it.
    Hello {
        session: Value,
        resume: Option<String>,
    },
    Session,
    /// Session load request by agent session ID, with the new session request
    /// as fallback.
    Load {
        session: Value,
        id: String,
    },
    Prompt,
    /// Request to set the option `id` to `value`.
    Set {
        id: String,
        value: String,
    },
}

struct Link {
    stdin: Mutex<Option<ChildStdin>>,
    session: Mutex<Option<String>>,
    /// Agent name, once the agent states it.
    name: Mutex<Option<String>>,
    /// Sign-in methods that the agent offers, each in the agent description.
    sign_in: Mutex<Vec<String>>,
    next: AtomicU64,
    asked: Mutex<HashMap<u64, Asked>>,
    events: Mutex<Sender<Event>>,
    waker: Arc<dyn Fn() + Send + Sync>,
    /// Last log lines from the agent, at most 12, reported on exit as the
    /// likely cause.
    said: Mutex<VecDeque<String>>,
    /// Session options, as last received from the agent.
    settings: Mutex<Vec<Setting>>,
    /// True while a session load is in progress. The agent replays the old
    /// session, which the stored conversation already holds.
    loading: AtomicBool,
}

impl Link {
    fn emit(&self, event: Event) {
        let sent = self.events.lock().unwrap().send(event);
        if sent.is_ok() {
            (self.waker)();
        }
    }

    /// Sends `message` to the agent. Returns false if the agent input is
    /// closed.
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

    /// Handles the agent response to request `id`.
    fn answered(&self, id: u64, message: &Value) {
        let Some(asked) = self.asked.lock().unwrap().remove(&id) else {
            return;
        };
        let error = message.get("error").filter(|error| !error.is_null());
        let why = error.map(why);
        let result = &message["result"];
        match (asked, why) {
            (Asked::Hello { .. }, Some(why)) => self.emit(Event::Failed(format!(
                "folio cannot start the agent: {why}"
            ))),
            (Asked::Hello { session, resume }, None) => {
                if result["protocolVersion"].as_u64() != Some(PROTOCOL) {
                    let theirs = &result["protocolVersion"];
                    return self.emit(Event::Failed(format!(
                        "The agent uses protocol version {theirs}, but folio uses version {PROTOCOL}"
                    )));
                }
                let info = &result["agentInfo"];
                let name = info["title"].as_str().or(info["name"].as_str());
                *self.name.lock().unwrap() = name.map(str::to_owned);
                let ways = result["authMethods"].as_array().into_iter().flatten();
                *self.sign_in.lock().unwrap() = ways
                    .filter_map(|way| {
                        let name = way["name"].as_str().filter(|name| !name.is_empty())?;
                        Some(match way["description"].as_str() {
                            Some(more) if !more.is_empty() => format!("{name} ({more})"),
                            _ => name.to_owned(),
                        })
                    })
                    .collect();
                // Resume the old session if the agent supports `loadSession`,
                // else start a new one.
                let can = result["agentCapabilities"]["loadSession"] == true;
                match resume.filter(|_| can) {
                    Some(id) => {
                        let mut again = session.clone();
                        again["sessionId"] = json!(id);
                        self.loading.store(true, Ordering::SeqCst);
                        self.request("session/load", again, Asked::Load { session, id });
                    }
                    None => {
                        self.request("session/new", session, Asked::Session);
                    }
                }
            }
            // If the old session is gone, start a new session and continue the
            // conversation there.
            (Asked::Load { session, .. }, Some(_)) => {
                self.loading.store(false, Ordering::SeqCst);
                self.request("session/new", session, Asked::Session);
            }
            (Asked::Load { id, .. }, None) => {
                self.loading.store(false, Ordering::SeqCst);
                *self.session.lock().unwrap() = Some(id.clone());
                self.heard(settings(result), true);
                self.emit(Event::Session { id, resumed: true });
                let name = self.name.lock().unwrap().clone();
                self.emit(Event::Ready(name));
            }
            (Asked::Session, Some(why)) => {
                // folio has no account of its own: the user signs in through
                // the agent program on this device.
                let ways = self.sign_in.lock().unwrap().join("; ");
                let how = match ways.is_empty() {
                    true => "To sign in, run the program of the agent in a terminal (Claude Code: `claude`, then `/login`)"
                        .to_owned(),
                    false => format!("Sign in: {ways}"),
                };
                self.emit(Event::Failed(format!(
                    "folio cannot start a session: {why}. {how}."
                )))
            }
            (Asked::Session, None) => match result["sessionId"].as_str() {
                Some(id) => {
                    *self.session.lock().unwrap() = Some(id.to_owned());
                    self.heard(settings(result), true);
                    self.emit(Event::Session {
                        id: id.to_owned(),
                        resumed: false,
                    });
                    let name = self.name.lock().unwrap().clone();
                    self.emit(Event::Ready(name));
                }
                None => self.emit(Event::Failed("The session has no id".to_owned())),
            },
            (Asked::Prompt, Some(why)) => self.emit(Event::Failed(why)),
            (Asked::Prompt, None) => {
                let stop = result["stopReason"].as_str().unwrap_or("end_turn");
                self.emit(Event::Done(stop.to_owned()));
            }
            (Asked::Set { .. }, Some(why)) => {
                self.emit(Event::Failed(format!("folio cannot change that: {why}")))
            }
            // Newer agents return all options, and older agents return nothing
            // for a set that succeeds.
            (Asked::Set { id, value }, None) => match result["configOptions"].is_array() {
                true => self.heard(settings(result), false),
                false => self.now(&id, &value),
            },
        }
    }

    /// Stores the options from the agent and sends them as an event. If `all`
    /// is false, keeps the models and modes from the older methods.
    fn heard(&self, mut said: Vec<Setting>, all: bool) {
        let mut settings = self.settings.lock().unwrap();
        if !all {
            let apart = |known: &&Setting| matches!(known.how, How::Model | How::Mode);
            let kept: Vec<Setting> = settings.iter().filter(apart).cloned().collect();
            for known in kept {
                match known.how {
                    How::Model => said.insert(0, known),
                    _ => said.push(known),
                }
            }
        }
        *settings = said.clone();
        drop(settings);
        self.emit(Event::Settings(said));
    }

    /// Sets the current value of option `id`, for the older methods, and sends
    /// all options.
    fn now(&self, id: &str, value: &str) {
        let mut settings = self.settings.lock().unwrap();
        if let Some(known) = settings.iter_mut().find(|known| known.id == id) {
            known.current = value.to_owned();
        }
        let all = settings.clone();
        drop(settings);
        self.emit(Event::Settings(all));
    }

    /// Handles a notification from the agent.
    fn told(&self, method: &str, params: &Value) {
        if method != "session/update" {
            return;
        }
        // Ignore updates during a session load, because the agent replays the
        // session from its start.
        if self.loading.load(Ordering::SeqCst) {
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
            // The options or their values changed.
            Some("config_option_update") => {
                self.heard(settings(update), false);
                None
            }
            Some("current_mode_update") => {
                if let Some(mode) = update["currentModeId"].as_str() {
                    self.now("mode", mode);
                }
                None
            }
            // Command lists and usage updates are not shown.
            _ => None,
        };
        if let Some(event) = event {
            self.emit(event);
        }
    }

    /// Handles a request from the agent.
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

/// Returns the error text from an agent: its message and its extra data, which
/// usually holds the reason.
fn why(error: &Value) -> String {
    let said = error["message"]
        .as_str()
        .unwrap_or("it did not give a reason");
    let data = &error["data"];
    let more = match data {
        Value::String(more) => Some(more.clone()),
        Value::Object(_) => ["details", "message", "error", "reason"]
            .iter()
            .find_map(|key| data[*key].as_str().map(str::to_owned))
            .or_else(|| Some(data.to_string())),
        Value::Null => None,
        other => Some(other.to_string()),
    };
    match more.filter(|more| !more.trim().is_empty() && more != said) {
        Some(more) => {
            let more: String = more.chars().take(600).collect();
            format!("{said}: {}", more.trim())
        }
        None => said.to_owned(),
    }
}

/// Returns the log lines that explain an agent exit: error lines, else the last
/// lines. Drops lines that only name the location of a full log.
pub(crate) fn last_words(said: &str) -> Vec<String> {
    let lines: Vec<&str> = said
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.contains("A complete log of this run"))
        .collect();
    let wrong = |line: &&str| {
        let lower = line.to_lowercase();
        [
            "error",
            "err!",
            "not found",
            "denied",
            "cannot",
            "failed",
            "unauthor",
            "access",
        ]
        .iter()
        .any(|word| lower.contains(word))
    };
    let mut telling: Vec<&str> = lines.iter().copied().filter(wrong).collect();
    if telling.is_empty() {
        telling = lines[lines.len().saturating_sub(2)..].to_vec();
    }
    // npm puts the same prefix on each line, so remove it.
    let plain = |line: &str| {
        let line = line
            .trim_start_matches("npm error")
            .trim_start_matches("npm ERR!");
        line.trim().to_owned()
    };
    let mut kept: Vec<String> = Vec::new();
    for line in telling.into_iter().map(plain) {
        if !line.is_empty() && !kept.contains(&line) {
            kept.push(line);
        }
    }
    kept.truncate(4);
    kept
}

/// Returns the display text of a content block.
fn shown(content: &Value) -> String {
    match content["type"].as_str() {
        Some("text") => content["text"].as_str().unwrap_or("").to_owned(),
        Some("resource_link") => content["uri"].as_str().unwrap_or("a file").to_owned(),
        Some(kind) => format!("[{kind}]"),
        None => String::new(),
    }
}

/// Returns the tool state from a tool update.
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

/// A started agent process.
pub struct Agent {
    link: Arc<Link>,
    child: Arc<Mutex<Option<Child>>>,
    /// Guard process that stops the agent processes if this program is killed
    /// and cannot stop them.
    guard: Mutex<Option<Child>>,
    events: Receiver<Event>,
}

/// A tool server for an agent: its name, program and arguments.
pub struct Tools {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
}

impl Agent {
    /// Starts an agent in `folder` with `tools`, and calls `waker` from another
    /// thread for each [`Event`]. Resumes `resume` if the agent can, and
    /// [`Event::Session`] reports which session opened.
    pub fn start(
        spec: &Spec,
        folder: &Path,
        tools: Option<Tools>,
        resume: Option<String>,
        waker: Arc<dyn Fn() + Send + Sync>,
    ) -> Agent {
        let (events, taken) = channel();
        let link = Arc::new(Link {
            stdin: Mutex::new(None),
            session: Mutex::new(None),
            name: Mutex::new(None),
            sign_in: Mutex::new(Vec::new()),
            next: AtomicU64::new(1),
            asked: Mutex::new(HashMap::new()),
            events: Mutex::new(events),
            waker,
            said: Mutex::new(VecDeque::new()),
            settings: Mutex::new(Vec::new()),
            loading: AtomicBool::new(false),
        });
        let child = Arc::new(Mutex::new(None));
        let agent = Agent {
            link: link.clone(),
            child: child.clone(),
            guard: Mutex::new(None),
            events: taken,
        };

        // On Windows an npm command is a script, which needs its full name with
        // extension.
        let names: &[&str] = if cfg!(windows) && Path::new(&spec.command).extension().is_none() {
            &["", ".exe", ".cmd", ".bat"]
        } else {
            &[""]
        };
        let mut started = Err(std::io::Error::from(std::io::ErrorKind::NotFound));
        for ending in names {
            let mut command = crate::run::quiet(&format!("{}{ending}", spec.command));
            command
                .args(&spec.args)
                .current_dir(started_in(spec, folder, crate::vaults::home()))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            // Give it its own process group, to stop all of it.
            #[cfg(unix)]
            std::os::unix::process::CommandExt::process_group(&mut command, 0);
            started = command.spawn();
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
                        "folio cannot find {}. Make sure that {} is installed and on the PATH.",
                        spec.command, spec.name
                    ),
                    _ => format!("folio cannot start {}: {e}", spec.command),
                };
                link.emit(Event::Failed(why));
                return agent;
            }
        };
        *link.stdin.lock().unwrap() = process.stdin.take();
        let (stdout, stderr) = (process.stdout.take(), process.stderr.take());
        // folio guards the agent: the guard gets its PID and a pipe that closes
        // when this program exits.
        if let Some(folio) = tools.as_ref().map(|tools| tools.command.as_str()) {
            let guard = crate::run::quiet(folio)
                .args(["guard", &process.id().to_string()])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            *agent.guard.lock().unwrap() = guard.ok();
        }
        *child.lock().unwrap() = Some(process);

        // Keep the last 12 log lines.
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
        link.request("initialize", hello, Asked::Hello { session, resume });
        agent
    }

    /// Returns the events since the last call.
    pub fn take(&self) -> Vec<Event> {
        self.events.try_iter().collect()
    }

    /// Returns true if a session is open and the agent accepts prompts.
    pub fn is_ready(&self) -> bool {
        self.link.session.lock().unwrap().is_some()
    }

    /// Sends a prompt of text and other protocol content blocks to the agent.
    /// Returns true if the agent received the prompt.
    pub fn prompt(&self, blocks: Vec<Value>) -> bool {
        let Some(session) = self.link.session.lock().unwrap().clone() else {
            return false;
        };
        let params = json!({ "sessionId": session, "prompt": blocks });
        self.link.request("session/prompt", params, Asked::Prompt)
    }

    /// Requests value `value` for session option `id`. Returns false if the
    /// option or the session does not exist.
    pub fn set(&self, id: &str, value: &str) -> bool {
        let Some(session) = self.link.session.lock().unwrap().clone() else {
            return false;
        };
        let settings = self.link.settings.lock().unwrap();
        let Some(how) = (settings.iter().find(|known| known.id == id)).map(|known| known.how)
        else {
            return false;
        };
        drop(settings);
        let (method, params) = match how {
            How::Option => (
                "session/set_config_option",
                json!({ "sessionId": session, "configId": id, "value": value }),
            ),
            How::Switch => (
                "session/set_config_option",
                json!({ "sessionId": session, "configId": id, "type": "boolean", "value": value == "true" }),
            ),
            How::Model => (
                "session/set_model",
                json!({ "sessionId": session, "modelId": value }),
            ),
            How::Mode => (
                "session/set_mode",
                json!({ "sessionId": session, "modeId": value }),
            ),
        };
        let asked = Asked::Set {
            id: id.to_owned(),
            value: value.to_owned(),
        };
        self.link.request(method, params, asked)
    }

    /// Requests that the agent stop its current work. The agent reports the
    /// stop.
    pub fn cancel(&self) {
        if let Some(session) = self.link.session.lock().unwrap().clone() {
            let params = json!({ "sessionId": session });
            self.link
                .send(&json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": params }));
        }
    }

    /// Sends `result` as the answer to agent request `request`.
    pub fn respond(&self, request: &Value, result: Value) {
        self.link
            .send(&json!({ "jsonrpc": "2.0", "id": request, "result": result }));
    }

    /// Sends an error with reason `why` for agent request `request`.
    pub fn refuse(&self, request: &Value, why: &str) {
        let error = json!({ "code": -32000, "message": why });
        self.link
            .send(&json!({ "jsonrpc": "2.0", "id": request, "error": error }));
    }

    /// Answers a permission request with choice `choice`, or cancels it if
    /// `choice` is `None`.
    pub fn decide(&self, request: &Value, choice: Option<&str>) {
        let outcome = match choice {
            Some(id) => json!({ "outcome": "selected", "optionId": id }),
            None => json!({ "outcome": "cancelled" }),
        };
        self.respond(request, json!({ "outcome": outcome }));
    }

    /// Stops the agent and all processes that it started.
    pub fn stop(&self) {
        // Stop the guard first, because a later process can reuse the agent
        // PID.
        if let Some(mut guard) = self.guard.lock().unwrap().take() {
            let _ = guard.kill();
            let _ = guard.wait();
        }
        // Stop the whole tree first, while its root process exists to find the
        // children.
        if let Some(mut child) = self.child.lock().unwrap().take() {
            end_all(&mut child);
            let _ = child.wait();
        }
        *self.link.stdin.lock().unwrap() = None;
    }
}

/// Stops a process and all processes that it started. An agent starts a shell
/// and tool servers, which keep vault access if they stay active.
fn end_all(child: &mut Child) {
    let id = child.id().to_string();
    let quietly = |program: &str, args: &[&str]| {
        let mut command = crate::run::quiet(program);
        command.args(args).stdin(Stdio::null());
        command.stdout(Stdio::null()).stderr(Stdio::null());
        let _ = command.status();
    };
    if cfg!(windows) {
        // Stop the process and its child tree.
        quietly("taskkill", &["/PID", &id, "/T", "/F"]);
    } else {
        // Stop the process group that it leads.
        quietly("kill", &["-TERM", "--", &format!("-{id}")]);
    }
    let _ = child.kill();
}

impl Drop for Agent {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Reads agent messages from `stdout` until the stream ends.
fn read(link: &Link, stdout: impl Read) {
    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        // Skip lines that are not JSON messages.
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

/// Returns the start folder: the vault for a vault agent, else the home folder
/// or the temp folder. A built-in agent stays out of the vault, because `npx`
/// runs packages from the start folder.
fn started_in(spec: &Spec, vault: &Path, home: Option<PathBuf>) -> PathBuf {
    if !Spec::known().contains(spec) {
        return vault.to_path_buf();
    }
    let home = home.filter(|home| home.is_dir());
    home.unwrap_or_else(std::env::temp_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_of_folios_own_is_not_started_in_the_vault() {
        let (vault, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mine = Some(home.path().to_path_buf());
        for spec in Spec::known() {
            assert_eq!(started_in(&spec, vault.path(), mine.clone()), home.path());
            let nowhere = Some(home.path().join("not-there"));
            for home in [None, nowhere] {
                let somewhere = started_in(&spec, vault.path(), home);
                assert!(!somewhere.starts_with(vault.path()), "{somewhere:?}");
            }
        }
        let theirs = Spec {
            name: "Claude Code".to_owned(),
            command: "python".to_owned(),
            args: vec!["tools/agent.py".to_owned()],
        };
        assert_eq!(started_in(&theirs, vault.path(), mine), vault.path());
    }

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

        let later = tool(&json!({ "toolCallId": "call_1", "status": "completed" }));
        assert_eq!(
            (later.title, later.status.as_deref()),
            (None, Some("completed"))
        );

        assert_eq!(shown(&json!({ "type": "text", "text": "hello" })), "hello");
        assert_eq!(shown(&json!({ "type": "image", "data": "..." })), "[image]");
    }

    #[test]
    fn what_can_be_chosen_about_a_session_is_read() {
        let opened = json!({
            "sessionId": "s",
            "configOptions": [
                {
                    "id": "model", "name": "Model", "category": "model", "type": "select",
                    "currentValue": "big",
                    "options": [
                        { "value": "big", "name": "Big", "description": "the most able" },
                        { "value": "small", "name": "Small" },
                    ],
                },
                {
                    "id": "effort", "name": "Effort", "category": "thought_level", "type": "select",
                    "currentValue": "high",
                    "options": [{ "group": "g", "name": "Levels", "options": [
                        { "value": "low", "name": "Low" }, { "value": "high", "name": "High" },
                    ] }],
                },
                { "id": "fast", "name": "Fast", "type": "boolean", "currentValue": true },
                { "id": "empty", "name": "Nothing to choose", "type": "select", "options": [] },
            ],
        });
        let found = settings(&opened);
        let ids: Vec<&str> = found.iter().map(|setting| setting.id.as_str()).collect();
        assert_eq!(ids, ["model", "effort", "fast"]);
        assert_eq!((found[0].value_name(), found[0].values.len()), ("Big", 2));
        assert_eq!(found[0].values[0].about, "the most able");
        assert_eq!(found[1].value_name(), "High");
        assert_eq!((found[2].value_name(), found[2].how), ("on", How::Switch));

        let older = json!({
            "sessionId": "s",
            "models": { "currentModelId": "b", "availableModels": [
                { "modelId": "a", "name": "A" }, { "modelId": "b", "name": "B" },
            ] },
            "modes": { "currentModeId": "ask", "availableModes": [
                { "id": "ask", "name": "Ask first" }, { "id": "go", "name": "Go ahead" },
            ] },
        });
        let found = settings(&older);
        assert_eq!(found.len(), 2);
        assert_eq!(
            (found[0].category.as_str(), found[0].value_name()),
            ("model", "B")
        );
        assert_eq!(
            (found[1].how, found[1].value_name()),
            (How::Mode, "Ask first")
        );
        let mut both = opened.clone();
        both["models"] = older["models"].clone();
        assert_eq!(settings(&both)[0].how, How::Option);
        assert!(settings(&json!({ "sessionId": "s" })).is_empty());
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

    #[test]
    fn a_command_saved_under_an_old_name_is_brought_up_to_date() {
        let spec = |args: &[&str]| Spec {
            name: "Claude Code".to_owned(),
            command: "npx".to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        };
        for old in [
            "@zed-industries/claude-code-acp",
            "@zed-industries/claude-agent-acp",
            "@zed-industries/claude-code-acp@0.16.2",
        ] {
            let mut saved = spec(&["-y", old]);
            assert!(saved.renew(), "{old}");
            assert_eq!(saved.args, ["-y", CLAUDE_ADAPTER]);
        }
        let mut current = Spec::known().remove(0);
        assert!(!current.renew());
        let mut own = spec(&["-y", "@zed-industries/claude-code-acp-fork"]);
        assert!(!own.renew());
        assert_eq!(own.args[1], "@zed-industries/claude-code-acp-fork");
    }

    #[test]
    fn what_went_wrong_is_said_as_the_agent_said_it() {
        let said = |error: Value| why(&error);
        assert_eq!(
            said(json!({ "message": "Internal error" })),
            "Internal error"
        );
        assert_eq!(
            said(json!({ "message": "Internal error", "data": "no such model" })),
            "Internal error: no such model"
        );
        assert_eq!(
            said(
                json!({ "message": "Internal error", "data": { "details": "you do not have access" } })
            ),
            "Internal error: you do not have access"
        );
        assert_eq!(
            said(json!({ "message": "Bad", "data": { "code": 7 } })),
            "Bad: {\"code\":7}"
        );
        assert_eq!(said(json!({ "code": 1 })), "it did not give a reason");

        let log = "npm warn deprecated something\n\
                   npm error code E404\n\
                   npm error 404 Not Found - GET https://registry.npmjs.org/nothing\n\
                   npm error 404\n\
                   npm error A complete log of this run can be found in: C:\\logs\\x.log\n";
        assert_eq!(
            last_words(log),
            [
                "code E404",
                "404 Not Found - GET https://registry.npmjs.org/nothing",
                "404"
            ]
        );
        assert_eq!(last_words("starting\nloading\nbye\n"), ["loading", "bye"]);
        assert!(last_words("\n\n").is_empty());
    }
}
