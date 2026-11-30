//! A conversation with an agent, as a window shows it: what was said on
//! each side, what the agent did, what it means to do, and what it is
//! waiting to be told.
//!
//! What was said is kept with the vault, in its sidecar, a file to a
//! conversation (`.folio/talks/claude-code.json`): the next time the agent
//! is talked to there, the conversation is as it was left. A conversation
//! that is put away, to begin another, goes to `.folio/talks/kept`.

use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use folio_core::SIDECAR_DIR;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agent::{Agent, Choice, Event, Setting, ToolUpdate};

/// One thing in the conversation, in the order they happened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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
    /// Goes up whenever there is something new to show. Each conversation
    /// counts up from a number of its own, and again from another when it
    /// is shown after another conversation was: its upper half says which
    /// showing of which conversation this is, and its lower half how far
    /// that has got.
    pub version: u64,
    pub(crate) link: Option<Agent>,
    /// What was said before the agent was ready to hear it.
    pub(crate) unsaid: Vec<Vec<Value>>,
    /// What the agent calls its session, to ask it for that one again.
    pub(crate) session: Option<String>,
    /// How much had been said when the agent was last started: what is
    /// before that was said in a session it may no longer have.
    since: usize,
    /// Whether anything has been said since the conversation was last
    /// written down, and when that was.
    unkept: bool,
    kept_at: Option<Instant>,
}

/// What folio says in a conversation where a session could not be taken up
/// again: the agent was not there for what is above it.
pub const REMEMBERS_FROM_HERE: &str = "The agent remembers from here.";

/// How often, at most, a conversation is written down while an answer is
/// coming, a few words at a time.
const KEEP_EVERY: Duration = Duration::from_secs(2);

/// A number for a conversation to count up from that none has counted up
/// from before. Whoever lays conversations out tells by the number whether
/// what it laid out last is still what there is to show, so no two
/// conversations may ever have had the same one.
fn fresh_version() -> u64 {
    static STARTED: AtomicU64 = AtomicU64::new(1);
    STARTED.fetch_add(1, Ordering::Relaxed) << 32
}

/// A conversation as it is written down.
#[derive(Serialize)]
struct Keeping<'a> {
    agent: &'a str,
    session: Option<&'a str>,
    entries: &'a [Entry],
}

/// The same, read back. (Each entry by itself: one that cannot be read,
/// which a later folio may have written, is passed over and the rest kept.)
#[derive(Deserialize)]
struct Kept {
    #[serde(default)]
    agent: String,
    #[serde(default)]
    session: Option<String>,
    #[serde(default)]
    entries: Vec<Value>,
}

/// The folder of a vault that its conversations are kept in.
fn folder(root: &Path) -> PathBuf {
    root.join(SIDECAR_DIR).join("talks")
}

/// The file the conversation with an agent is kept in, going by which of
/// the agents in the settings it is.
fn file(root: &Path, spec: &str) -> PathBuf {
    let letters = spec.trim().chars().map(|c| match c {
        c if c.is_alphanumeric() => c.to_ascii_lowercase(),
        _ => '-',
    });
    let name: String = letters.collect();
    let name = match name.trim_matches('-') {
        "" => "agent",
        name => name,
    };
    folder(root).join(format!("{name}.json"))
}

/// Put away the conversation that is kept with an agent, so that the next
/// one starts with nothing said: the file goes to a folder beside it, under
/// a name with the time in it. Returns where it went, if there was one.
pub(crate) fn put_away(root: &Path, spec: &str) -> std::io::Result<Option<PathBuf>> {
    let file = file(root, spec);
    if !file.is_file() {
        return Ok(None);
    }
    let kept = folder(root).join("kept");
    std::fs::create_dir_all(&kept)?;
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    let when = chrono::Local::now().format("%Y%m%d-%H%M%S");
    // (Two put away in the same second are both kept.)
    let mut to = kept.join(format!("{stem}-{when}.json"));
    let mut again = 1;
    while to.exists() {
        again += 1;
        to = kept.join(format!("{stem}-{when}-{again}.json"));
    }
    std::fs::rename(&file, &to)?;
    Ok(Some(to))
}

impl Talk {
    /// The conversation with one of a vault's agents: as it was kept, if
    /// one was, and otherwise with nothing said. The agent has yet to be
    /// started.
    pub(crate) fn open(root: &Path, agent: String) -> Talk {
        let mut talk = Talk {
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
            status: Status::Stopped,
            asking: None,
            version: fresh_version(),
            link: None,
            unsaid: Vec::new(),
            session: None,
            since: 0,
            unkept: false,
            kept_at: None,
        };
        let file = file(root, &talk.spec);
        let Ok(text) = std::fs::read_to_string(&file) else {
            return talk;
        };
        match serde_json::from_str::<Kept>(&text) {
            Ok(kept) => {
                let read = |entry: Value| serde_json::from_value::<Entry>(entry).ok();
                talk.entries = kept.entries.into_iter().filter_map(read).collect();
                // What the agent was in the middle of when it was last
                // heard from, it never finished.
                for entry in &mut talk.entries {
                    if let Entry::Tool { status, .. } = entry
                        && matches!(status.as_str(), "pending" | "in_progress")
                    {
                        *status = "failed".to_owned();
                    }
                }
                talk.session = kept.session.filter(|session| !session.is_empty());
                if !kept.agent.is_empty() {
                    talk.agent = kept.agent;
                }
            }
            // A file that cannot be read is passed over, and moved aside so
            // that the conversation there is from now on is not written
            // over whatever it was.
            Err(e) => {
                tracing::warn!("could not read {}: {e}", file.display());
                let _ = std::fs::rename(&file, file.with_extension("unreadable.json"));
            }
        }
        talk
    }

    /// It is shown again, after another conversation was: whoever lays it
    /// out has that one laid out, and has to be able to tell.
    pub(crate) fn shown_anew(&mut self) {
        self.version = fresh_version();
    }

    /// The agent has been started, for the first time or again.
    pub(crate) fn start(&mut self, link: Agent) {
        self.link = Some(link);
        self.status = Status::Starting;
        self.settings.clear();
        self.plan.clear();
        self.since = self.entries.len();
        self.version += 1;
    }

    /// Write the conversation down in the vault's sidecar, if anything has
    /// been said since it last was. While an answer is coming it is not
    /// written for every few words of it, unless it has to be `now`: when
    /// the window is closing, say.
    pub(crate) fn keep(&mut self, root: &Path, now: bool) {
        if !self.unkept {
            return;
        }
        let lately = self.kept_at.is_some_and(|at| at.elapsed() < KEEP_EVERY);
        if !now && self.status == Status::Working && lately {
            return;
        }
        self.unkept = false;
        self.kept_at = Some(Instant::now());
        // (A conversation in which nothing has been said is not one yet.)
        if self.entries.is_empty() {
            return;
        }
        let keeping = Keeping {
            agent: &self.agent,
            session: self.session.as_deref(),
            entries: &self.entries,
        };
        let file = file(root, &self.spec);
        // Written beside where it goes and then put there, so that what is
        // there is never half of a conversation.
        let written = (|| -> std::io::Result<()> {
            let text = serde_json::to_string(&keeping)?;
            std::fs::create_dir_all(folder(root))?;
            let beside = file.with_extension("json.new");
            std::fs::write(&beside, text.as_bytes())?;
            if std::fs::rename(&beside, &file).is_err() {
                std::fs::write(&file, text.as_bytes())?;
                let _ = std::fs::remove_file(&beside);
            }
            Ok(())
        })();
        if let Err(e) = written {
            tracing::warn!("could not keep {}: {e}", file.display());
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
        self.unkept = true;
    }

    /// Tell the agent something, or keep it until the agent can be told.
    pub(crate) fn say(&mut self, shown: String, blocks: Vec<Value>) {
        self.entries.push(Entry::You(shown));
        self.version += 1;
        self.unkept = true;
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
        // (What it lets be chosen, what it means to do and what it asks
        // are not part of what was said.)
        let apart = matches!(
            event,
            Event::Settings(_)
                | Event::Plan(_)
                | Event::Permission { .. }
                | Event::Read { .. }
                | Event::Write { .. }
        );
        self.unkept |= !apart;
        match event {
            Event::Session { id, resumed } => {
                self.session = Some(id);
                // A new session under an old conversation: the agent was
                // not there for what is above this. (Said once, however
                // often it is started with nothing said in between.)
                let above = self.since.checked_sub(1);
                let told = above.is_some_and(|above| {
                    matches!(&self.entries[above], Entry::Note(note) if note == REMEMBERS_FROM_HERE)
                });
                if !resumed && self.since > 0 && !told {
                    let line = Entry::Note(REMEMBERS_FROM_HERE.to_owned());
                    self.entries.insert(self.since, line);
                }
            }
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
        self.unkept = true;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_said_is_written_down_and_read_back() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path();
        let mut talk = Talk::open(root, "Some Agent".to_owned());
        assert!(talk.entries.is_empty() && talk.session.is_none());
        // With nothing said there is nothing to keep.
        talk.keep(root, true);
        assert!(!file(root, "Some Agent").exists());

        let session = Event::Session {
            id: "s-1".to_owned(),
            resumed: false,
        };
        talk.take(session);
        talk.say("hello".to_owned(), Vec::new());
        talk.take(Event::Text("Hel".to_owned()));
        talk.take(Event::Text("lo.".to_owned()));
        talk.take(Event::Thought("hm".to_owned()));
        let tool = |status: &str| ToolUpdate {
            id: "t1".to_owned(),
            title: Some("Edit a.md".to_owned()),
            kind: Some("edit".to_owned()),
            status: Some(status.to_owned()),
            paths: vec!["a.md".to_owned()],
        };
        talk.take(Event::Tool(tool("pending")));
        talk.take(Event::Tool(tool("completed")));
        talk.take(Event::Done("cancelled".to_owned()));
        let said = talk.entries.clone();
        assert_eq!(said.len(), 6, "{said:?}");
        talk.keep(root, false);
        let kept = file(root, "Some Agent");
        assert_eq!(
            kept.strip_prefix(root).unwrap(),
            Path::new(".folio/talks/some-agent.json")
        );
        // Written once: nothing more is written until more is said.
        std::fs::remove_file(&kept).unwrap();
        talk.keep(root, true);
        assert!(!kept.exists());
        talk.note("One more thing.");
        talk.keep(root, false);

        let again = Talk::open(root, "Some Agent".to_owned());
        assert_eq!(again.entries[..6], said[..]);
        assert_eq!(again.entries.len(), 7);
        assert_eq!(again.session.as_deref(), Some("s-1"));
        assert!(again.link.is_none() && again.status == Status::Stopped);
        // No two conversations are ever at the same number.
        assert_ne!(again.version >> 32, talk.version >> 32);

        // Put away, it is under another name, and there is none kept.
        let to = put_away(root, "Some Agent").unwrap().expect("one was kept");
        assert!(to.starts_with(root.join(".folio/talks/kept")) && to.is_file());
        assert!(Talk::open(root, "Some Agent".to_owned()).entries.is_empty());
        assert_eq!(put_away(root, "Some Agent").unwrap(), None);

        // What an agent was in the middle of when it was last heard from
        // is not shown as still being done.
        let mut busy = Talk::open(root, "Busy".to_owned());
        busy.take(Event::Tool(tool("in_progress")));
        busy.keep(root, true);
        let again = Talk::open(root, "Busy".to_owned());
        assert!(
            matches!(&again.entries[0], Entry::Tool { status, .. } if status == "failed"),
            "{:?}",
            again.entries
        );
    }

    #[test]
    fn where_an_agents_memory_begins_is_marked_under_what_it_was_not_there_for() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut talk = Talk::open(dir.path(), "A".to_owned());
        let session = |resumed: bool| Event::Session {
            id: "s".to_owned(),
            resumed,
        };
        // Nothing was said before a first session: nothing to mark.
        talk.since = talk.entries.len();
        talk.take(session(false));
        assert!(talk.entries.is_empty());
        talk.note("earlier");
        // A session taken up again is one the agent remembers.
        talk.since = talk.entries.len();
        talk.take(session(true));
        assert_eq!(talk.entries.len(), 1);
        // A new one is marked, above what was said while it was starting.
        talk.since = talk.entries.len();
        talk.entries.push(Entry::You("said meanwhile".to_owned()));
        talk.take(session(false));
        let mark = Entry::Note(REMEMBERS_FROM_HERE.to_owned());
        assert_eq!(talk.entries[1], mark);
        assert_eq!(talk.entries.len(), 3);
    }
}
