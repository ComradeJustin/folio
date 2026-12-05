//! Agent conversations and their transcripts on disk. `Talk` holds one
//! conversation, and `Entry` is one item of it.

use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use folio_core::SIDECAR_DIR;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agent::{Agent, Choice, Event, Setting, ToolUpdate};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Entry {
    You(String),
    /// Reply of the agent, in Markdown as written.
    Agent(String),
    Thought(String),
    Tool {
        id: String,
        title: String,
        /// Tool kind: `read`, `edit`, `delete`, `move`, `search`, `execute`,
        /// `think`, `fetch` or `other`.
        kind: String,
        /// Tool status: `pending`, `in_progress`, `completed` or `failed`.
        status: String,
        paths: Vec<String>,
    },
    /// Message from folio about the agent, for example a stop or a failed
    /// start.
    Note(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Starting,
    Ready,
    Working,
    Stopped,
}

/// Permission request from the agent that awaits an answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Asking {
    pub(crate) request: Value,
    pub title: String,
    pub choices: Vec<Choice>,
}

/// Panel keys as display text, for example `Space a a`. A key is empty if the
/// vault removes it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Keys {
    pub talk: String,
    pub hide: String,
    pub end: String,
}

pub struct Talk {
    pub agent: String,
    /// Name of the agent entry in the settings.
    pub spec: String,
    pub settings: Vec<Setting>,
    pub keys: Keys,
    pub entries: Vec<Entry>,
    pub plan: Vec<(String, String)>,
    pub input: String,
    /// Cursor distance from the end of the input, in characters.
    pub back: usize,
    pub focused: bool,
    /// True if the panel is hidden. The agent continues its work.
    pub hidden: bool,
    pub status: Status,
    pub asking: Option<Asking>,
    /// Revision used to invalidate frontend layout across sessions.
    pub version: u64,
    pub(crate) link: Option<Agent>,
    /// Messages that the user sent before the agent was ready.
    pub(crate) unsaid: Vec<Vec<Value>>,
    pub(crate) session: Option<String>,
    /// Number of entries at the last agent start. Earlier entries belong to an
    /// earlier session of the agent.
    since: usize,
    /// True if there are new entries since the last write of the conversation.
    /// `last_save` holds the time of that write.
    unkept: bool,
    last_save: Option<(Instant, bool)>,
}

pub const REMEMBERS_FROM_HERE: &str = "The agent has context from this point only.";

/// Minimum interval between conversation writes while an answer arrives in
/// parts.
const KEEP_EVERY: Duration = Duration::from_secs(2);

/// Returns the first revision of a new range, so each session has a distinct
/// range of layout revisions.
fn fresh_version() -> u64 {
    static STARTED: AtomicU64 = AtomicU64::new(1);
    STARTED.fetch_add(1, Ordering::Relaxed) << 32
}

#[derive(Serialize)]
struct Keeping<'a> {
    agent: &'a str,
    session: Option<&'a str>,
    entries: &'a [Entry],
}

/// Saved conversation, as read back. An entry that is not readable, for example
/// from a later version, is skipped.
#[derive(Deserialize)]
struct Kept {
    #[serde(default)]
    agent: String,
    #[serde(default)]
    session: Option<String>,
    #[serde(default)]
    entries: Vec<Value>,
}

fn folder(root: &Path) -> PathBuf {
    root.join(SIDECAR_DIR).join("talks")
}

/// Returns the conversation file of the agent entry `spec`.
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

/// Moves the saved conversation of `spec` to a time-stamped file in the `kept`
/// folder, so the next conversation starts empty. Returns the new path, or
/// `None` if there is no conversation.
pub(crate) fn put_away(root: &Path, spec: &str) -> std::io::Result<Option<PathBuf>> {
    let file = file(root, spec);
    if !file.is_file() {
        return Ok(None);
    }
    let kept = folder(root).join("kept");
    std::fs::create_dir_all(&kept)?;
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    let when = chrono::Local::now().format("%Y%m%d-%H%M%S");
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
    /// Restores the saved transcript of the agent `agent`.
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
            last_save: None,
        };
        let file = file(root, &talk.spec);
        let Ok(text) = std::fs::read_to_string(&file) else {
            return talk;
        };
        match serde_json::from_str::<Kept>(&text) {
            Ok(kept) => {
                let read = |entry: Value| serde_json::from_value::<Entry>(entry).ok();
                talk.entries = kept.entries.into_iter().filter_map(read).collect();
                // A tool that was pending or in progress at the last save did
                // not finish.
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
            // Move an unreadable file aside, so the new conversation does not
            // overwrite it.
            Err(e) => {
                tracing::warn!("could not read {}: {e}", file.display());
                let _ = std::fs::rename(&file, file.with_extension("unreadable.json"));
            }
        }
        talk
    }

    /// Gives the conversation a new layout revision after another conversation
    /// is shown, so the frontend detects the change.
    pub(crate) fn shown_anew(&mut self) {
        self.version = fresh_version();
    }

    /// Records a start or restart of the agent.
    pub(crate) fn start(&mut self, link: Agent) {
        self.link = Some(link);
        self.status = Status::Starting;
        self.settings.clear();
        self.plan.clear();
        self.since = self.entries.len();
        self.version += 1;
    }

    /// Writes the conversation to the vault sidecar if there are new entries.
    /// During an answer, writes are limited to one each `KEEP_EVERY`, unless
    /// `now` is true.
    pub(crate) fn keep(&mut self, root: &Path, now: bool) {
        if !self.unkept {
            return;
        }
        if !now
            && self.last_save.is_some_and(|(at, failed)| {
                (failed || self.status == Status::Working) && at.elapsed() < KEEP_EVERY
            })
        {
            return;
        }
        self.unkept = false;
        // An empty conversation is not written.
        if self.entries.is_empty() {
            return;
        }
        let keeping = Keeping {
            agent: &self.agent,
            session: self.session.as_deref(),
            entries: &self.entries,
        };
        let file = file(root, &self.spec);
        let written = serde_json::to_vec(&keeping)
            .map_err(std::io::Error::from)
            .and_then(|bytes| folio_core::atomic_write(&folder(root), &file, &bytes));
        self.last_save = Some((Instant::now(), written.is_err()));
        if let Err(e) = written {
            self.unkept = true;
            tracing::warn!("could not keep {}: {e}", file.display());
        }
    }

    /// Returns the cursor position in the input, in bytes.
    pub fn caret(&self) -> usize {
        crate::field::caret(&self.input, self.back)
    }

    /// Adds a message from folio, not from the user or the agent.
    pub(crate) fn note(&mut self, text: impl Into<String>) {
        self.entries.push(Entry::Note(text.into()));
        self.version += 1;
        self.unkept = true;
    }

    /// Sends a message to the agent, or holds it until the agent is ready.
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
            _ => self.note("There is no agent session."),
        }
    }

    /// Applies an event from the agent. Returns a vault request of the agent,
    /// for the caller to answer.
    pub(crate) fn take(&mut self, event: Event) -> Option<Event> {
        self.version += 1;
        // Settings, plans and requests are not conversation text.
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
                // A new session under an old conversation gets one marker,
                // because the agent does not have the earlier entries.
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
                // Send the held messages now that the agent is ready.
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
                    "max_tokens" => Some("The agent reached the output limit.".to_owned()),
                    "max_turn_requests" => Some("The agent reached the step limit.".to_owned()),
                    "refusal" => Some("Refused.".to_owned()),
                    other => Some(format!("The agent stopped: {other}.")),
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
                // An agent that exits before it is ready did not start.
                let started = self.status != Status::Starting;
                self.status = Status::Stopped;
                self.drop_question();
                self.link = None;
                let gone = match started {
                    true => "The agent stopped.",
                    false => "The agent did not start.",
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

    /// Returns the agent setting of `category`, for example `model`, if any.
    pub fn setting(&self, category: &str) -> Option<&Setting> {
        let of_kind = |setting: &&Setting| setting.category == category;
        self.settings.iter().find(of_kind)
    }

    /// Removes the question that the agent no longer waits for.
    fn drop_question(&mut self) {
        self.asking = None;
    }

    /// Updates a known tool entry of the agent, or adds a new one.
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

    /// Answers the agent permission request with the choice at index `choice`.
    /// `None` drops the question.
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

    /// Returns the index of the first choice of kind `kind`, for example
    /// `allow` or `reject`.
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
        assert_ne!(again.version >> 32, talk.version >> 32);

        let to = put_away(root, "Some Agent").unwrap().expect("one was kept");
        assert!(to.starts_with(root.join(".folio/talks/kept")) && to.is_file());
        assert!(Talk::open(root, "Some Agent".to_owned()).entries.is_empty());
        assert_eq!(put_away(root, "Some Agent").unwrap(), None);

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
        talk.since = talk.entries.len();
        talk.take(session(false));
        assert!(talk.entries.is_empty());
        talk.note("earlier");
        talk.since = talk.entries.len();
        talk.take(session(true));
        assert_eq!(talk.entries.len(), 1);
        talk.since = talk.entries.len();
        talk.entries.push(Entry::You("said meanwhile".to_owned()));
        talk.take(session(false));
        let mark = Entry::Note(REMEMBERS_FROM_HERE.to_owned());
        assert_eq!(talk.entries[1], mark);
        assert_eq!(talk.entries.len(), 3);
    }
}
