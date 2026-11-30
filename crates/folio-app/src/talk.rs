//! A conversation with an agent, as a window shows it: what was said on
//! each side, what the agent did, what it means to do, and what it is
//! waiting to be told.

use serde_json::Value;

use crate::agent::{Agent, Choice, Event, Setting, ToolUpdate};

/// One thing in the conversation, in the order they happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// What was said to the agent.
    You(String),
    /// What it said: Markdown, as it wrote it.
    Agent(String),
    /// What it thought on the way.
    Thought(String),
    /// Something it did.
    Tool {
        id: String,
        title: String,
        /// `read`, `edit`, `delete`, `move`, `search`, `execute`, `think`,
        /// `fetch` or `other`.
        kind: String,
        /// `pending`, `in_progress`, `completed` or `failed`.
        status: String,
        /// The files it had to do with.
        paths: Vec<String>,
    },
    /// Something folio has to say of it: that it stopped, or could not be
    /// started.
    Note(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Started, and not yet ready to be talked to.
    Starting,
    /// Waiting to be told something.
    Ready,
    /// Answering.
    Working,
    /// Gone, or never there.
    Stopped,
}

/// Leave that the agent has asked for, and is waiting on.
#[derive(Debug, Clone, PartialEq)]
pub struct Asking {
    pub(crate) request: Value,
    /// What it wants to do.
    pub title: String,
    pub choices: Vec<Choice>,
}

/// The keys that have to do with the panel, as they are said (`Space a a`),
/// for the panel to say them. Any may be nothing, where the vault has taken
/// the key away.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Keys {
    /// Gives the panel the keys.
    pub talk: String,
    /// Puts the panel out of sight, and brings it back.
    pub hide: String,
    /// Ends the session.
    pub end: String,
}

pub struct Talk {
    /// What the agent is called.
    pub agent: String,
    /// Which of the agents in the settings it is.
    pub spec: String,
    /// What can be chosen about the session: its model, and so on.
    pub settings: Vec<Setting>,
    pub keys: Keys,
    pub entries: Vec<Entry>,
    /// What it means to do, a step at a time, each with how far it has got.
    pub plan: Vec<(String, String)>,
    /// What is being typed to it.
    pub input: String,
    /// How far back from the end of that the cursor is, in characters.
    pub back: usize,
    /// Whether the keys go to that, rather than to the note.
    pub focused: bool,
    /// Put out of sight for now; the agent goes on with what it is doing.
    pub hidden: bool,
    pub status: Status,
    pub asking: Option<Asking>,
    /// Goes up whenever there is something new to show.
    pub version: u64,
    pub(crate) link: Option<Agent>,
    /// What was said before the agent was ready to hear it.
    pub(crate) unsaid: Vec<Vec<Value>>,
}

impl Talk {
    pub(crate) fn new(agent: String, link: Agent) -> Talk {
        Talk {
            spec: agent.clone(),
            agent,
            settings: Vec::new(),
            keys: Keys::default(),
            entries: Vec::new(),
            plan: Vec::new(),
            input: String::new(),
            back: 0,
            focused: true,
            hidden: false,
            status: Status::Starting,
            asking: None,
            version: 0,
            link: Some(link),
            unsaid: Vec::new(),
        }
    }

    /// Where in what is being typed the cursor is, in bytes.
    pub fn caret(&self) -> usize {
        crate::field::caret(&self.input, self.back)
    }

    /// Say something that is neither side's: what folio has to say.
    pub(crate) fn note(&mut self, text: impl Into<String>) {
        self.entries.push(Entry::Note(text.into()));
        self.version += 1;
    }

    /// Tell the agent something, or keep it until the agent can be told.
    pub(crate) fn say(&mut self, shown: String, blocks: Vec<Value>) {
        self.entries.push(Entry::You(shown));
        self.version += 1;
        match &self.link {
            Some(link) if link.is_ready() => {
                link.prompt(blocks);
                self.status = Status::Working;
            }
            Some(_) if self.status != Status::Stopped => self.unsaid.push(blocks),
            _ => self.note("No agent running."),
        }
    }

    /// Take in something the agent said, did or asked. What it asks of the
    /// vault is given back, for whoever has the vault to answer.
    pub(crate) fn take(&mut self, event: Event) -> Option<Event> {
        self.version += 1;
        match event {
            Event::Ready(name) => {
                if let Some(name) = name.filter(|name| !name.is_empty()) {
                    self.agent = name;
                }
                self.status = Status::Ready;
                // What was said while it was starting is said now.
                if let (Some(link), false) = (&self.link, self.unsaid.is_empty()) {
                    for blocks in self.unsaid.drain(..) {
                        link.prompt(blocks);
                    }
                    self.status = Status::Working;
                }
            }
            Event::Text(text) => match self.entries.last_mut() {
                Some(Entry::Agent(said)) => said.push_str(&text),
                _ => self.entries.push(Entry::Agent(text)),
            },
            Event::Thought(text) => match self.entries.last_mut() {
                Some(Entry::Thought(thought)) => thought.push_str(&text),
                _ => self.entries.push(Entry::Thought(text)),
            },
            Event::Tool(update) => self.tool(update),
            Event::Plan(steps) => self.plan = steps,
            Event::Settings(settings) => self.settings = settings,
            Event::Permission {
                request,
                title,
                choices,
            } => {
                self.asking = Some(Asking {
                    request,
                    title,
                    choices,
                })
            }
            Event::Done(stop) => {
                self.status = Status::Ready;
                self.drop_question();
                let why = match stop.as_str() {
                    "end_turn" => None,
                    "cancelled" => Some("Stopped.".to_owned()),
                    "max_tokens" => Some("Out of room to answer.".to_owned()),
                    "max_turn_requests" => Some("Step limit reached.".to_owned()),
                    "refusal" => Some("Refused.".to_owned()),
                    other => Some(format!("Stopped: {other}.")),
                };
                if let Some(why) = why {
                    self.entries.push(Entry::Note(why));
                }
            }
            Event::Failed(why) => {
                self.entries.push(Entry::Note(why));
                self.drop_question();
                let ready = self.link.as_ref().is_some_and(Agent::is_ready);
                self.status = if ready {
                    Status::Ready
                } else {
                    Status::Stopped
                };
            }
            Event::Exited(said) => {
                // One that goes before it could be talked to never started.
                let started = self.status != Status::Starting;
                self.status = Status::Stopped;
                self.drop_question();
                self.link = None;
                let gone = match started {
                    true => "The agent stopped.",
                    false => "The agent could not start.",
                };
                let words = crate::agent::last_words(&said);
                self.entries.push(Entry::Note(match words.is_empty() {
                    true => gone.to_owned(),
                    false => format!("{gone}\n{}", words.join("\n")),
                }));
            }
            asks @ (Event::Read { .. } | Event::Write { .. }) => return Some(asks),
        }
        None
    }

    /// The setting of a kind, if the agent has one: `model`, say.
    pub fn setting(&self, category: &str) -> Option<&Setting> {
        let of_kind = |setting: &&Setting| setting.category == category;
        self.settings.iter().find(of_kind)
    }

    /// A question the agent is no longer waiting on.
    fn drop_question(&mut self) {
        self.asking = None;
    }

    /// What is now known of a tool it is using: one it has been seen using
    /// already, or a new one.
    fn tool(&mut self, update: ToolUpdate) {
        let known = self.entries.iter_mut().rev().find_map(|entry| match entry {
            Entry::Tool {
                id,
                title,
                kind,
                status,
                paths,
            } if *id == update.id => Some((title, kind, status, paths)),
            _ => None,
        });
        match known {
            Some((title, kind, status, paths)) => {
                *title = update.title.unwrap_or(std::mem::take(title));
                *kind = update.kind.unwrap_or(std::mem::take(kind));
                *status = update.status.unwrap_or(std::mem::take(status));
                for path in update.paths {
                    if !paths.contains(&path) {
                        paths.push(path);
                    }
                }
            }
            None => self.entries.push(Entry::Tool {
                id: update.id,
                title: update.title.unwrap_or_else(|| "A tool".to_owned()),
                kind: update.kind.unwrap_or_else(|| "other".to_owned()),
                status: update.status.unwrap_or_else(|| "pending".to_owned()),
                paths: update.paths,
            }),
        }
    }

    /// Answer what the agent is asking leave for: with one of its choices,
    /// by where it is in the list, or with none, which drops the question.
    pub(crate) fn answer(&mut self, choice: Option<usize>) {
        let Some(asking) = self.asking.take() else {
            return;
        };
        self.version += 1;
        let chosen = choice.and_then(|index| asking.choices.get(index));
        if let Some(link) = &self.link {
            link.decide(&asking.request, chosen.map(|choice| choice.id.as_str()));
        }
        let said = match chosen {
            Some(choice) => format!("{}: {}", asking.title, choice.name),
            None => format!("{}: not answered", asking.title),
        };
        self.entries.push(Entry::Note(said));
    }

    /// Where in its choices the first of a kind is: `allow` or `reject`.
    pub(crate) fn choice_of(&self, kind: &str) -> Option<usize> {
        let choices = &self.asking.as_ref()?.choices;
        choices
            .iter()
            .position(|choice| choice.kind.starts_with(kind))
    }
}
