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
            spec("Claude Code", "npx", &["-y", CLAUDE_ADAPTER]),
            spec("Gemini", "gemini", &["--experimental-acp"]),
        ]
    }

    /// Bring up to date a command that settings saved a while ago may still
    /// have: the program that lets Claude Code speak the protocol has had
    /// other names, and under those it is no longer kept up, and in time
    /// stops working. Returns whether anything was changed.
    pub fn renew(&mut self) -> bool {
        let mut changed = false;
        for arg in &mut self.args {
            for old in RETIRED_ADAPTERS {
                // With or without a version asked for (`name@1.2`).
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

/// The program, fetched by `npx`, that lets Claude Code speak the protocol;
/// and the names it had before, which are no longer kept up.
const CLAUDE_ADAPTER: &str = "@agentclientprotocol/claude-agent-acp";
const RETIRED_ADAPTERS: &[&str] = &[
    "@zed-industries/claude-code-acp",
    "@zed-industries/claude-agent-acp",
];

/// One of the answers an agent offers when it asks leave to do something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub name: String,
    /// `allow_once`, `allow_always`, `reject_once` or `reject_always`.
    pub kind: String,
}

/// Something about a session that can be chosen: which model answers, how
/// it goes about its work, how hard it thinks. What the agent calls it, the
/// values it can have, and the one it has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setting {
    pub id: String,
    pub name: String,
    /// What kind of thing it is, where the agent says: `model`, `mode`,
    /// `thought_level`.
    pub category: String,
    /// The value it has.
    pub current: String,
    pub values: Vec<Offer>,
    how: How,
}

/// A value that a [`Setting`] can have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub value: String,
    pub name: String,
    pub about: String,
}

/// How a setting is set: as the protocol has it now, or one of the two
/// ways it had before, which some agents still speak.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    Option,
    Switch,
    Model,
    Mode,
}

impl Setting {
    /// What its value is called.
    pub fn value_name(&self) -> &str {
        let found = self.values.iter().find(|offer| offer.value == self.current);
        found.map_or(self.current.as_str(), |offer| offer.name.as_str())
    }
}

/// What a session says can be chosen about it, as it says so when it is
/// opened: its options, and the models and modes of agents that still say
/// those apart.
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
                // The values, which may come in groups.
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
    /// It has a session: what the agent calls it, to ask for it again
    /// another day; and whether it is one that was asked for again, with
    /// what was said in it remembered, rather than a new one.
    Session {
        id: String,
        resumed: bool,
    },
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
    /// What can be chosen about the session, and what is: all of it, each
    /// time any of it changes.
    Settings(Vec<Setting>),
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
    /// The session to ask for once it has said hello; and the one it had
    /// before, to ask for again if it can do that.
    Hello {
        session: Value,
        resume: Option<String>,
    },
    Session,
    /// A session it had before, by what it called it; and the session to
    /// ask for if it no longer has that one.
    Load {
        session: Value,
        id: String,
    },
    Prompt,
    /// A setting, to have this value.
    Set {
        id: String,
        value: String,
    },
}

struct Link {
    stdin: Mutex<Option<ChildStdin>>,
    session: Mutex<Option<String>>,
    /// What the agent calls itself, once it has said.
    name: Mutex<Option<String>>,
    /// The ways it said it can be signed in to, each as it describes it.
    sign_in: Mutex<Vec<String>>,
    next: AtomicU64,
    asked: Mutex<HashMap<u64, Asked>>,
    events: Mutex<Sender<Event>>,
    waker: Arc<dyn Fn() + Send + Sync>,
    /// The last of what it wrote for the log: said when it goes, as the
    /// likeliest reason why.
    said: Mutex<VecDeque<String>>,
    /// What can be chosen about the session, as last heard.
    settings: Mutex<Vec<Setting>>,
    /// Whether a session it had before is being taken up again: until it
    /// is, what the agent tells of is that session said over, which the
    /// conversation that was kept here has already.
    loading: AtomicBool,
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
        let why = error.map(why);
        let result = &message["result"];
        match (asked, why) {
            (Asked::Hello { .. }, Some(why)) => {
                self.emit(Event::Failed(format!("Could not start: {why}")))
            }
            (Asked::Hello { session, resume }, None) => {
                if result["protocolVersion"].as_u64() != Some(PROTOCOL) {
                    let theirs = &result["protocolVersion"];
                    return self.emit(Event::Failed(format!(
                        "Protocol version {theirs}; folio speaks {PROTOCOL}"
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
                // The session it had before is asked for again, where the
                // agent says it can do that; and a new one where it cannot.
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
            // A session it no longer has is not the end of anything: a new
            // one is asked for, and the conversation goes on in that.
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
                // folio keeps no account of its own with anyone: an agent
                // is signed in to with its own program, on this machine.
                let ways = self.sign_in.lock().unwrap().join("; ");
                let how = match ways.is_empty() {
                    true => "If it wants signing in, do that with its own program in a \
                             terminal (Claude Code: `claude`, then `/login`)"
                        .to_owned(),
                    false => format!("Sign in: {ways}"),
                };
                self.emit(Event::Failed(format!("No session: {why}. {how}.")))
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
                self.emit(Event::Failed(format!("Could not change that: {why}")))
            }
            // It says what everything is now; or, the older ways, nothing,
            // and it is as it was asked to be.
            (Asked::Set { id, value }, None) => match result["configOptions"].is_array() {
                true => self.heard(settings(result), false),
                false => self.now(&id, &value),
            },
        }
    }

    /// Take in what the agent says its options are, and tell of them.
    /// `all` is whether that is everything there is to choose; otherwise
    /// what was said the older ways (its models and modes, apart) is kept.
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

    /// A setting has a value now: one of those said the older ways.
    fn now(&self, id: &str, value: &str) {
        let mut settings = self.settings.lock().unwrap();
        if let Some(known) = settings.iter_mut().find(|known| known.id == id) {
            known.current = value.to_owned();
        }
        let all = settings.clone();
        drop(settings);
        self.emit(Event::Settings(all));
    }

    /// The agent told of something, without asking anything.
    fn told(&self, method: &str, params: &Value) {
        if method != "session/update" {
            return;
        }
        // (A session being taken up again is said over from its start.)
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
            // What can be chosen has changed, or what was chosen has.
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
            // What it says of its commands and usage is not shown.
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

/// What an agent says went wrong, as far as it says: its message, and
/// whatever more it gives, which is where the reason usually is.
fn why(error: &Value) -> String {
    let said = error["message"].as_str().unwrap_or("it did not say why");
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

/// Of what an agent wrote for its log before it went, the lines that say
/// why: those that speak of something wrong, or failing those the last few.
/// What only says where a longer log is kept is left out.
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
    // npm says the same thing on several lines, each under the same few
    // words: those words once are enough.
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
    /// Something standing by to end the agent's programs if this program
    /// is killed, and so never gets to end them itself.
    guard: Mutex<Option<Child>>,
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
    ///
    /// `resume` is a session the agent had before, by what it called it:
    /// that one is taken up again if the agent can do that and still has
    /// it, and otherwise a new one is opened. Which it was is said by
    /// [`Event::Session`].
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

        // On Windows a command installed by npm is a script, which has to
        // be asked for by its whole name.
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
            // With a group of its own, so that all of it can be ended.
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
        // folio's own program stands guard over it: it is told the agent's
        // number and holds a pipe from here, which closes when this
        // program goes, however it goes.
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
        link.request("initialize", hello, Asked::Hello { session, resume });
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

    /// Choose something about the session: the value a setting is to
    /// have. The agent says when it has it. Returns whether there was such
    /// a setting, and an agent to tell.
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

    /// End it, and everything it started.
    pub fn stop(&self) {
        // (The guard is stood down first: there is nothing left for it to
        // do, and it should not do it to whatever has the number next.)
        if let Some(mut guard) = self.guard.lock().unwrap().take() {
            let _ = guard.kill();
            let _ = guard.wait();
        }
        // All of it first, while what started the rest is still there to
        // be found by: told that nobody is listening, it may go by itself,
        // and leave the rest with nothing to find them from.
        if let Some(mut child) = self.child.lock().unwrap().take() {
            end_all(&mut child);
            let _ = child.wait();
        }
        *self.link.stdin.lock().unwrap() = None;
    }
}

/// End a program and whatever it started. An agent is seldom one program:
/// the command that starts it starts a shell, which starts the agent, which
/// starts the servers of the tools it was given; and ending only the first
/// leaves the rest running, with the vault still in their hands.
fn end_all(child: &mut Child) {
    let id = child.id().to_string();
    let quietly = |program: &str, args: &[&str]| {
        let mut command = crate::run::quiet(program);
        command.args(args).stdin(Stdio::null());
        command.stdout(Stdio::null()).stderr(Stdio::null());
        let _ = command.status();
    };
    if cfg!(windows) {
        // The program, and the tree of what it started.
        quietly("taskkill", &["/PID", &id, "/T", "/F"]);
    } else {
        // The group it was started as the first of.
        quietly("kill", &["-TERM", "--", &format!("-{id}")]);
    }
    let _ = child.kill();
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

/// The folder an agent's program is started in. What the agent works on is
/// the vault whichever it is: it is told so when a session is made (`cwd`).
///
/// An agent that the vault names is started in the vault, as the vault's
/// other programs are: what it is started with may be written from there
/// (`python tools/agent.py`), and it runs only once it has been allowed.
/// One that folio comes with is started in the user's own folder instead.
/// A program takes what is in the folder it is started in for its own:
/// `npx` runs a package of the name it is given out of that folder's
/// `node_modules` before the one it would fetch, and on Windows a script
/// looks there first for the programs it calls. Started in a vault, an
/// agent of folio's own would so run what the vault had put there, in a
/// vault whose programs had not been allowed.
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
        // Those folio comes with are started in the user's own folder,
        // whatever the vault has in it;
        for spec in Spec::known() {
            assert_eq!(started_in(&spec, vault.path(), mine.clone()), home.path());
            // (or, where that cannot be told, in none of the vault's.)
            let nowhere = Some(home.path().join("not-there"));
            for home in [None, nowhere] {
                let somewhere = started_in(&spec, vault.path(), home);
                assert!(!somewhere.starts_with(vault.path()), "{somewhere:?}");
            }
        }
        // and one the vault names, which has to have been allowed, in the
        // vault: so is one that only has the name of one of folio's.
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
    fn what_can_be_chosen_about_a_session_is_read() {
        // As the protocol has it now: options, whose values may be grouped.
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

        // As it was before, and as some agents still say it.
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
        // Said both ways, it is taken as the newer way says it.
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
        // What is current, or someone's own, is left alone.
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
        assert_eq!(said(json!({ "code": 1 })), "it did not say why");

        // Of a log, the lines that say why, without npm's own words and
        // without where the rest of the log is.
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
