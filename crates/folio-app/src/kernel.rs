//! Running code in Jupyter kernels.
//!
//! A kernel is a program that runs the code of one language and stays
//! running, so that a block can use what an earlier one defined; and that
//! says what the code printed and showed in messages, so that a picture or
//! a table is something it can send. Whoever has Jupyter has some: one for
//! Python, and one for each other language that has been set up for it. A
//! block is run in a kernel for its language where there is one.
//!
//! Kernels are found by their kernelspecs: folders with a `kernel.json` in
//! them, in the places Jupyter keeps them. One is started with a file that
//! says which ports to listen on and what key to sign with, and is spoken to
//! over ZeroMQ in the Jupyter messaging protocol: code is sent to it on one
//! socket, what comes of the code is published on another, and it is told
//! to leave off or to shut down on a third.
//!
//! A note has a kernel to itself, started by the first block that is run in
//! it and ended when the note is closed.

use std::{
    collections::{BTreeMap, HashMap},
    ffi::OsString,
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    time::{Duration, Instant},
};

use base64::Engine;
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use tokio::{runtime::Runtime, task::JoinHandle};
use zeromq::{
    DealerSendHalf, DealerSocket, Socket, SocketRecv, SocketSend, SubSocket, ZmqError, ZmqMessage,
};

use crate::run::{self, Handle, Printed};

/// How long the kernels that were found are taken to be the kernels there
/// are. One that has just been installed is found without starting again;
/// and a note with many blocks does not have the disk searched for each.
const FOUND_FOR: Duration = Duration::from_secs(5);

/// How long a kernel has to start listening, and to answer. (Some take
/// their time, the first time they are started; and one that is taking too
/// long can be stopped like anything else that is running.)
const START_WITHIN: Duration = Duration::from_secs(120);

/// How long a kernel that was asked something as it started is waited on
/// before it is asked again.
const ASK_AGAIN: Duration = Duration::from_millis(250);

/// How often what is being waited for is looked at again: whether the
/// kernel is still there, and whether the run has been told to stop.
const TICK: Duration = Duration::from_millis(25);

/// How long a kernel has to leave off what it is doing once it is told to,
/// before it is ended instead.
const LEAVE_OFF_WITHIN: Duration = Duration::from_secs(5);

/// How long the second of the two things that end a run is waited for once
/// the first has come: the answer to the request, and word that the kernel
/// is idle again.
const SETTLE_WITHIN: Duration = Duration::from_secs(2);

/// The version of the messaging protocol spoken.
const PROTOCOL: &str = "5.3";

/// What comes between whom a message is for and the message, on the wire.
const DELIMITER: &[u8] = b"<IDS|MSG>";

// ---- the kernels there are ---------------------------------------------------

/// A kernel there is to start: what its `kernel.json` says of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    /// What Jupyter knows it by: the name of its folder.
    pub name: String,
    /// The folder its `kernel.json` is in.
    pub folder: PathBuf,
    /// The command that starts it, with `{connection_file}` where the file
    /// that says how to reach it is to be named.
    pub argv: Vec<String>,
    pub display_name: String,
    pub language: String,
    /// Whether it is told to leave off by a message, rather than a signal.
    pub interrupt_by_message: bool,
    /// What it is to have in its environment.
    pub env: BTreeMap<String, String>,
}

impl Spec {
    /// The kernel a folder holds, if it holds a `kernel.json` that says how
    /// to start one.
    fn read(folder: &Path) -> Option<Spec> {
        let text = std::fs::read_to_string(folder.join("kernel.json")).ok()?;
        let said: Value = serde_json::from_str(&text).ok()?;
        let word = |name: &str| said[name].as_str().unwrap_or_default().to_owned();
        let argv: Option<Vec<String>> = (said["argv"].as_array()?.iter())
            .map(|word| word.as_str().map(str::to_owned))
            .collect();
        let argv = argv.filter(|argv| !argv.is_empty())?;
        let env = said["env"].as_object().map(|env| {
            let set = env.iter();
            set.filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
                .collect()
        });
        Some(Spec {
            name: folder.file_name()?.to_str()?.to_lowercase(),
            folder: folder.to_path_buf(),
            argv,
            display_name: word("display_name"),
            language: word("language"),
            interrupt_by_message: said["interrupt_mode"] == "message",
            env: env.unwrap_or_default(),
        })
    }

    /// What to call it where something is said of it.
    fn called(&self) -> &str {
        match self.display_name.as_str() {
            "" => &self.name,
            name => name,
        }
    }
}

/// The folders kernels are kept in on this machine, the ones looked in
/// first coming first.
pub fn folders() -> Vec<PathBuf> {
    folders_given(&|name| std::env::var_os(name))
}

/// The folders kernels are kept in, given what the environment says: where
/// the user says to look (`JUPYTER_PATH`); Jupyter's own folder of the
/// user's; the folder Python keeps what one user has installed in, which is
/// where a kernel installed with `pip install --user` is; the Python
/// environment that is switched on, if one is; beside each folder of
/// programs on the `PATH`, which is where an installed Python, an
/// environment or a package manager keeps what is shared; and the folders
/// that are for everyone on the machine.
fn folders_given(env: &dyn Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let env = |name: &str| env(name).filter(|value| !value.is_empty());
    let folder = |name: &str| env(name).map(PathBuf::from);
    let home = folder(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    let in_home = |inside: &str| home.as_ref().map(|home| home.join(inside));
    let mut data: Vec<PathBuf> = Vec::new();
    if let Some(listed) = env("JUPYTER_PATH") {
        data.extend(std::env::split_paths(&listed));
    }
    match folder("JUPYTER_DATA_DIR") {
        Some(own) => data.push(own),
        None if cfg!(windows) => data.extend(folder("APPDATA").map(|all| all.join("jupyter"))),
        None if cfg!(target_os = "macos") => data.extend(in_home("Library/Jupyter")),
        None => {
            let shared = folder("XDG_DATA_HOME").or_else(|| in_home(".local/share"));
            data.extend(shared.map(|shared| shared.join("jupyter")));
        }
    }
    let shared_in = |prefix: PathBuf| prefix.join("share").join("jupyter");
    let own_python = folder("PYTHONUSERBASE").or_else(|| match cfg!(windows) {
        true => folder("APPDATA").map(|all| all.join("Python")),
        false => in_home(".local"),
    });
    data.extend(own_python.map(shared_in));
    if cfg!(target_os = "macos") {
        // (A Python that is a framework keeps a folder for each version.)
        let versions = in_home("Library/Python").and_then(|all| std::fs::read_dir(all).ok());
        let mut versions: Vec<PathBuf> = (versions.into_iter().flatten().flatten())
            .map(|version| version.path())
            .collect();
        versions.sort();
        data.extend(versions.into_iter().rev().map(shared_in));
    }
    for switched_on in ["VIRTUAL_ENV", "CONDA_PREFIX"] {
        data.extend(folder(switched_on).map(shared_in));
    }
    let path = env("PATH").unwrap_or_default();
    for programs in std::env::split_paths(&path).filter(|folder| folder.is_absolute()) {
        // (Programs are in the folder itself on Windows, and in a folder
        // of their own inside it everywhere else, and sometimes there.)
        data.extend(
            programs
                .parent()
                .map(|above| shared_in(above.to_path_buf())),
        );
        data.push(shared_in(programs));
    }
    match cfg!(windows) {
        true => data.extend(folder("PROGRAMDATA").map(|all| all.join("jupyter"))),
        false => {
            let everyone = ["/usr/local/share", "/usr/share", "/opt/homebrew/share"];
            data.extend(everyone.map(|shared| Path::new(shared).join("jupyter")));
        }
    }
    let mut folders: Vec<PathBuf> = Vec::new();
    for kernels in data.into_iter().map(|data| data.join("kernels")) {
        if !folders.contains(&kernels) {
            folders.push(kernels);
        }
    }
    folders
}

/// The kernels in some folders. Where two have one name, the one in the
/// folder that comes first is the one there is, as Jupyter has it.
pub fn specs_in(folders: &[PathBuf]) -> Vec<Spec> {
    let mut specs: Vec<Spec> = Vec::new();
    for folder in folders {
        let inside = std::fs::read_dir(folder);
        let mut inside: Vec<Spec> = (inside.into_iter().flatten().flatten())
            .filter_map(|entry| Spec::read(&entry.path()))
            .collect();
        inside.sort_by(|one, other| one.name.cmp(&other.name));
        for spec in inside {
            if !specs.iter().any(|known| known.name == spec.name) {
                specs.push(spec);
            }
        }
    }
    specs
}

/// The kernels on this machine.
pub fn installed() -> Arc<Vec<Spec>> {
    static FOUND: Mutex<Option<(Instant, Arc<Vec<Spec>>)>> = Mutex::new(None);
    let mut found = FOUND
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match found.as_ref() {
        Some((at, specs)) if at.elapsed() < FOUND_FOR => specs.clone(),
        _ => {
            let specs = Arc::new(specs_in(&folders()));
            *found = Some((Instant::now(), specs.clone()));
            specs
        }
    }
}

/// What a language is called among kernels, whatever a block of code or a
/// kernel calls it.
fn language_name(language: &str) -> String {
    let language = language.trim().to_lowercase();
    let known = match language.as_str() {
        "py" | "python3" | "ipython" => "python",
        "js" | "node" | "nodejs" => "javascript",
        "ts" => "typescript",
        "sh" | "shell" => "bash",
        "ps1" | "pwsh" => "powershell",
        "jl" => "julia",
        "rb" => "ruby",
        "rs" => "rust",
        "pl" => "perl",
        "hs" => "haskell",
        "kt" => "kotlin",
        "cs" | "csharp" => "c#",
        "fs" | "fsharp" => "f#",
        "cpp" | "cxx" | "c++11" | "c++14" | "c++17" | "c++20" | "c++23" => "c++",
        other => other,
    };
    known.to_owned()
}

/// The kernel for a language among some, if there is one: the one a block
/// names for itself (`python3`, `ir`), or the first that is for the
/// language the block is in.
pub fn for_language<'a>(specs: &'a [Spec], language: &str) -> Option<&'a Spec> {
    let named = language.trim().to_lowercase();
    if named.is_empty() {
        return None;
    }
    let wanted = language_name(&named);
    let by_name = specs.iter().find(|spec| spec.name == named);
    by_name.or_else(|| {
        let mut specs = specs.iter();
        specs.find(|spec| language_name(&spec.language) == wanted)
    })
}

/// The kernel on this machine for a language, if there is one.
pub fn find(language: &str) -> Option<Spec> {
    for_language(&installed(), language).cloned()
}

// ---- messages ------------------------------------------------------------------

/// A message of the Jupyter protocol.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    /// What comes before it on the wire: whom it is for, or what it was
    /// published as.
    pub before: Vec<Vec<u8>>,
    pub header: Value,
    /// The header of the message this one is an answer to, or came of.
    pub parent: Value,
    pub metadata: Value,
    pub content: Value,
}

/// The signature of the parts of a message: their HMAC-SHA256 under the
/// key of the connection, in hexadecimal. With no key, nothing is signed.
pub fn sign(key: &[u8], parts: &[impl AsRef<[u8]>]) -> String {
    let Some(mut mac) = Hmac::<Sha256>::new_from_slice(key)
        .ok()
        .filter(|_| !key.is_empty())
    else {
        return String::new();
    };
    for part in parts {
        mac.update(part.as_ref());
    }
    let signature = mac.finalize().into_bytes();
    signature.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl Message {
    /// A message to send: of a kind, in a session, saying something.
    pub fn new(kind: &str, session: &str, content: Value) -> Message {
        let header = json!({
            "msg_id": uuid::Uuid::new_v4().to_string(),
            "session": session,
            "username": "folio",
            "date": chrono::Utc::now().to_rfc3339(),
            "msg_type": kind,
            "version": PROTOCOL,
        });
        Message {
            before: Vec::new(),
            header,
            parent: json!({}),
            metadata: json!({}),
            content,
        }
    }

    /// What kind of message it is: `execute_request`, `stream`, `status`.
    pub fn kind(&self) -> &str {
        self.header["msg_type"].as_str().unwrap_or_default()
    }

    pub fn id(&self) -> &str {
        self.header["msg_id"].as_str().unwrap_or_default()
    }

    /// Whether it is an answer to the message with this id, or came of it.
    pub fn answers(&self, id: &str) -> bool {
        self.parent["msg_id"].as_str() == Some(id)
    }

    /// The message as it goes on the wire, signed with the connection's
    /// key: whom it is for, the delimiter, the signature, and its four
    /// parts as JSON.
    pub fn frames(&self, key: &[u8]) -> Vec<Vec<u8>> {
        let parts = [&self.header, &self.parent, &self.metadata, &self.content]
            .map(|part| part.to_string().into_bytes());
        let mut frames = self.before.clone();
        frames.push(DELIMITER.to_vec());
        frames.push(sign(key, &parts).into_bytes());
        frames.extend(parts);
        frames
    }

    /// The message that came off the wire in these frames, if it is one
    /// and is signed as the key signs it.
    pub fn from_frames(frames: &[impl AsRef<[u8]>], key: &[u8]) -> Result<Message, String> {
        let delimiter = frames.iter().position(|frame| frame.as_ref() == DELIMITER);
        let at = delimiter.ok_or("it has no delimiter")?;
        let [signature, parts @ ..] = &frames[at + 1..] else {
            return Err("it has no signature".to_owned());
        };
        let Some(parts) = parts.get(..4) else {
            return Err("it has not all its parts".to_owned());
        };
        if sign(key, parts).as_bytes() != signature.as_ref() {
            return Err("it is not signed with the key".to_owned());
        }
        let read = |part: &dyn AsRef<[u8]>| {
            let read = serde_json::from_slice::<Value>(part.as_ref());
            read.map_err(|e| format!("a part of it is not JSON: {e}"))
        };
        Ok(Message {
            before: (frames[..at].iter())
                .map(|frame| frame.as_ref().to_vec())
                .collect(),
            header: read(&parts[0])?,
            parent: read(&parts[1])?,
            metadata: read(&parts[2])?,
            content: read(&parts[3])?,
        })
    }
}

/// What a kernel sent as one of the ways to show something: text, in one
/// piece or in lines.
fn text_of(sent: &Value) -> Option<String> {
    match sent {
        Value::String(text) => Some(text.clone()),
        Value::Array(lines) => lines.iter().map(Value::as_str).collect(),
        _ => None,
    }
}

// ---- telling a kernel to leave off -------------------------------------------

#[cfg(windows)]
mod system {
    //! On Windows a kernel is interrupted by an event it is given when it
    //! is started, which it waits on; and it is given a handle on the
    //! program that started it, so as to end when that does.

    use std::{ffi::c_void, process::Command};

    type RawHandle = *mut c_void;

    /// Who may have a handle, and whether what is started from here gets
    /// it too.
    #[repr(C)]
    struct SecurityAttributes {
        length: u32,
        descriptor: *mut c_void,
        inherit: i32,
    }

    const DUPLICATE_SAME_ACCESS: u32 = 2;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateEventW(
            attributes: *const SecurityAttributes,
            manual_reset: i32,
            initial_state: i32,
            name: *const u16,
        ) -> RawHandle;
        fn SetEvent(event: RawHandle) -> i32;
        fn CloseHandle(handle: RawHandle) -> i32;
        fn GetCurrentProcess() -> RawHandle;
        fn DuplicateHandle(
            from_process: RawHandle,
            from: RawHandle,
            to_process: RawHandle,
            to: *mut RawHandle,
            access: u32,
            inherit: i32,
            options: u32,
        ) -> i32;
    }

    /// A handle of the system's that a program started from here gets
    /// with it. (Kept as a number, which is what it is to everything but
    /// the system, and what the kernel is told it as.)
    struct Inherited(usize);

    impl Inherited {
        /// An event, not yet set.
        fn event() -> Option<Inherited> {
            let attributes = SecurityAttributes {
                length: size_of::<SecurityAttributes>() as u32,
                descriptor: std::ptr::null_mut(),
                inherit: 1,
            };
            // SAFETY: a call into the system with a pointer to a structure
            // that is laid out as it documents and outlives the call.
            let event = unsafe { CreateEventW(&attributes, 0, 0, std::ptr::null()) };
            if event.is_null() {
                return None;
            }
            Some(Inherited(event as usize))
        }

        /// This program itself.
        fn this_program() -> Option<Inherited> {
            let mut handle: RawHandle = std::ptr::null_mut();
            // SAFETY: calls into the system; the one pointer is to where
            // it is to put the handle it makes, which outlives the call.
            let made = unsafe {
                let this = GetCurrentProcess();
                DuplicateHandle(this, this, this, &mut handle, 0, 1, DUPLICATE_SAME_ACCESS)
            };
            if made == 0 || handle.is_null() {
                return None;
            }
            Some(Inherited(handle as usize))
        }
    }

    impl Drop for Inherited {
        fn drop(&mut self) {
            // SAFETY: the handle is one that was made here and has not been
            // closed.
            unsafe { CloseHandle(self.0 as RawHandle) };
        }
    }

    /// The means of telling one kernel to leave off what it is doing.
    pub struct Interrupt {
        event: Option<Inherited>,
        /// Held only until the kernel has been started and has its own.
        this_program: Option<Inherited>,
    }

    impl Interrupt {
        /// Have a kernel that is about to be started be one that can be
        /// told to leave off, and that ends when this program does.
        pub fn prepare(command: &mut Command) -> Interrupt {
            let (event, this_program) = (Inherited::event(), Inherited::this_program());
            if let Some(event) = &event {
                command.env("JPY_INTERRUPT_EVENT", event.0.to_string());
                // (What it was called once, for a kernel that has not heard.)
                command.env("IPY_INTERRUPT_EVENT", event.0.to_string());
            }
            if let Some(this_program) = &this_program {
                command.env("JPY_PARENT_PID", this_program.0.to_string());
            }
            Interrupt {
                event,
                this_program,
            }
        }

        /// The kernel has been started.
        pub fn started(&mut self, _process: u32) {
            drop(self.this_program.take());
        }

        /// Tell the kernel to leave off. Whether it could be told.
        pub fn signal(&self) -> bool {
            // SAFETY: the event is one that was made here and is not closed
            // while this has it.
            let set = |event: &Inherited| unsafe { SetEvent(event.0 as RawHandle) } != 0;
            self.event.as_ref().is_some_and(set)
        }

        /// End everything the kernel started with it. (Here its own
        /// process is all there is to end, and that is ended as any is.)
        pub fn end(&self) {}
    }
}

#[cfg(not(windows))]
mod system {
    //! Everywhere else a kernel is interrupted by the signal a terminal
    //! sends for Ctrl-C. It is started in a group of its own, as Jupyter
    //! starts it, so that the signal reaches what it has started too and
    //! nothing else; and it is told which program started it, so as to end
    //! when that does.

    use std::{os::unix::process::CommandExt, process::Command};

    const SIGINT: i32 = 2;
    const SIGKILL: i32 = 9;

    unsafe extern "C" {
        fn kill(process: i32, signal: i32) -> i32;
    }

    /// The means of telling one kernel to leave off what it is doing.
    pub struct Interrupt {
        process: Option<u32>,
    }

    impl Interrupt {
        /// Have a kernel that is about to be started be one that can be
        /// told to leave off, and that ends when this program does.
        pub fn prepare(command: &mut Command) -> Interrupt {
            command.process_group(0);
            command.env("JPY_PARENT_PID", std::process::id().to_string());
            Interrupt { process: None }
        }

        /// The kernel has been started.
        pub fn started(&mut self, process: u32) {
            self.process = Some(process);
        }

        fn send(&self, signal: i32) -> bool {
            // SAFETY: a call into the system with two numbers. (A group is
            // named by the process that leads it, with a minus sign.)
            let sent = |process: u32| unsafe { kill(-(process as i32), signal) } == 0;
            self.process.is_some_and(sent)
        }

        /// Tell the kernel to leave off. Whether it could be told.
        pub fn signal(&self) -> bool {
            self.send(SIGINT)
        }

        /// End everything the kernel started with it. This is for before
        /// the kernel's own process has been waited for: until then the
        /// group's number is its own, and no other's.
        pub fn end(&self) {
            self.send(SIGKILL);
        }
    }
}

// ---- a kernel that is running ------------------------------------------------

/// Which socket of a kernel a message came from, or goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Channel {
    /// Where code is sent to be run, and the answer comes back.
    Shell,
    /// Where it is told to leave off, and to shut down.
    Control,
    /// Where what comes of the code is published.
    Iopub,
}

/// The threads that kernels are spoken to on: a few, for all of them.
fn runtime() -> Option<&'static Runtime> {
    static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
    let made = RUNTIME.get_or_init(|| {
        let mut builder = tokio::runtime::Builder::new_multi_thread();
        builder.worker_threads(2).thread_name("folio-kernels");
        builder.enable_all().build().ok()
    });
    made.as_ref()
}

/// Pass on what comes from one socket of a kernel, for as long as there is
/// anyone to pass it on to. What it publishes while nothing is being run
/// in it (`wanted` says whether anything is) is let go by: nobody is
/// waiting for it, and code that left something printing behind it would
/// otherwise have all of that kept for the next block to wade through.
async fn listen(
    mut socket: impl SocketRecv + Send + 'static,
    from: Channel,
    key: Vec<u8>,
    heard: Sender<(Channel, Message)>,
    wanted: Arc<AtomicBool>,
) {
    loop {
        match socket.recv().await {
            Ok(_) if from == Channel::Iopub && !wanted.load(Ordering::Acquire) => {}
            Ok(frames) => match Message::from_frames(&frames.into_vec(), &key) {
                Ok(message) => {
                    if heard.send((from, message)).is_err() {
                        return;
                    }
                }
                Err(why) => tracing::debug!("a kernel sent what was not read: {why}"),
            },
            // The kernel has gone, or is going. Whoever is waiting on it
            // finds that out from its process, not from here.
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
}

/// What a kernelspec says a kernel is to have in its environment, with
/// what that takes from the environment there is now put in: `${PATH}` and
/// `$PATH` are what `PATH` is, as Jupyter has it, so that a kernel can be
/// given a folder of its own in front of the others. A name for nothing
/// that is set is left as it is written, and `$$` is a dollar sign.
fn with_environment(value: &str, set_now: &dyn Fn(&str) -> Option<String>) -> String {
    let named = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut said = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(at) = rest.find('$') {
        said.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        // How much of what follows is the name, and how much is written
        // for it altogether.
        let (name, written) = match after.strip_prefix('{').map(|inside| inside.find('}')) {
            Some(Some(end)) => (&after[1..=end], end + 2),
            Some(None) => ("", 0),
            None => {
                let end = after.find(|c: char| !named(c)).unwrap_or(after.len());
                (&after[..end], end)
            }
        };
        let set = Some(name).filter(|name| !name.is_empty()).and_then(set_now);
        match set {
            Some(set) => said.push_str(&set),
            None if after.starts_with('$') => {
                said.push('$');
                rest = &after[1..];
                continue;
            }
            None => said.push_str(&rest[at..at + 1 + written]),
        }
        rest = &after[written..];
    }
    said + rest
}

/// Ports that nothing is listening on, for a kernel to listen on.
fn free_ports(count: usize) -> std::io::Result<Vec<u16>> {
    // (All held at once, so that they are all different.)
    let held: Vec<TcpListener> = (0..count)
        .map(|_| TcpListener::bind(("127.0.0.1", 0)))
        .collect::<Result<_, _>>()?;
    let ports = held.iter().map(|held| Ok(held.local_addr()?.port()));
    ports.collect()
}

/// Write a file that only the user can read: it holds a key.
fn write_private(file: &Path, text: &str) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(file)?.write_all(text.as_bytes())
}

/// A kernel that has been started for a note.
pub struct Kernel {
    spec: Spec,
    /// Its process, while nothing is being run in it. (While something is,
    /// whoever can stop the run has it.)
    child: Option<Child>,
    /// The file it was told how to be reached in.
    file: PathBuf,
    key: Vec<u8>,
    session: String,
    shell: Option<DealerSendHalf>,
    control: Option<DealerSendHalf>,
    /// What it has sent, from all its sockets, in the order it came; and
    /// whether what it publishes is wanted just now.
    heard: Receiver<(Channel, Message)>,
    wanted: Arc<AtomicBool>,
    listening: Vec<JoinHandle<()>>,
    interrupt: system::Interrupt,
    /// The last of what it wrote where errors go, which is where it says
    /// why it would not start.
    said: Arc<Mutex<Vec<u8>>>,
}

/// The kernels of one note, by their names.
pub type Kernels = Arc<Mutex<HashMap<String, Kernel>>>;

/// How a block came out of a kernel.
struct Ran {
    ok: bool,
    /// Whether the kernel is still there.
    alive: bool,
}

impl Kernel {
    /// Start a kernel, in a folder, and wait until it answers. Its process
    /// is left with `handle`, so that it can be stopped meanwhile.
    fn start(spec: &Spec, folder: &Path, handle: &Handle) -> Result<Kernel, String> {
        let ports = free_ports(5).map_err(|e| format!("no ports for a kernel: {e}"))?;
        let key = uuid::Uuid::new_v4().to_string();
        let name = format!("folio-kernel-{}.json", uuid::Uuid::new_v4());
        let file = std::env::temp_dir().join(name);
        let connection = json!({
            "transport": "tcp",
            "ip": "127.0.0.1",
            "shell_port": ports[0],
            "iopub_port": ports[1],
            "stdin_port": ports[2],
            "control_port": ports[3],
            "hb_port": ports[4],
            "key": key,
            "signature_scheme": "hmac-sha256",
            "kernel_name": spec.name,
        });
        write_private(&file, &connection.to_string())
            .map_err(|e| format!("could not write {}: {e}", file.display()))?;

        let said_of = |word: &String| {
            word.replace("{connection_file}", &file.to_string_lossy())
                .replace("{resource_dir}", &spec.folder.to_string_lossy())
        };
        let argv: Vec<String> = spec.argv.iter().map(said_of).collect();
        let set_now = |name: &str| std::env::var(name).ok();
        let env = spec.env.iter();
        let env = env.map(|(name, value)| (name, with_environment(value, &set_now)));
        let mut command = run::quiet(&argv[0]);
        command
            .args(&argv[1..])
            .current_dir(folder)
            .envs(env)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut interrupt = system::Interrupt::prepare(&mut command);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => {
                let _ = std::fs::remove_file(&file);
                return Err(run::not_found(&argv[0], &e));
            }
        };
        interrupt.started(child.id());

        // What it says where errors go is read for as long as it runs, so
        // that it never waits to be read; the last of it is kept.
        let said = Arc::new(Mutex::new(Vec::new()));
        if let Some(mut errors) = child.stderr.take() {
            let said = said.clone();
            std::thread::spawn(move || {
                let mut chunk = [0u8; 4096];
                while let Ok(read @ 1..) = errors.read(&mut chunk) {
                    let mut said = said.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    said.extend_from_slice(&chunk[..read]);
                    let surplus = said.len().saturating_sub(8192);
                    said.drain(..surplus);
                }
            });
        }
        handle.hold(child);

        let (hearing, heard) = channel();
        let mut kernel = Kernel {
            spec: spec.clone(),
            child: None,
            file,
            key: key.into_bytes(),
            session: uuid::Uuid::new_v4().to_string(),
            shell: None,
            control: None,
            heard,
            wanted: Arc::new(AtomicBool::new(true)),
            listening: Vec::new(),
            interrupt,
            said,
        };
        let ready = kernel
            .connect(&ports, hearing, handle)
            .and_then(|()| kernel.wait_until_ready(handle));
        match ready {
            Ok(()) => Ok(kernel),
            Err(why) => {
                // (It is ended, if it has not ended itself, as it is let
                // go of; and it may have said why it would not start.)
                kernel.child = handle.lock().take();
                let called = spec.called();
                // (Stopped as it started, it did not fail to start.)
                if handle.is_stopped() {
                    return Err(format!("(the {called} kernel was stopped as it started)"));
                }
                let said = kernel.said.lock().map(|said| run::tidy(&said));
                let said = said.unwrap_or_default();
                Err(match said.is_empty() {
                    true => format!("the {called} kernel did not start: {why}"),
                    false => format!("{said}\n(the {called} kernel did not start: {why})"),
                })
            }
        }
    }

    /// Reach the kernel's sockets, once it is listening on them.
    fn connect(
        &mut self,
        ports: &[u16],
        hearing: Sender<(Channel, Message)>,
        handle: &Handle,
    ) -> Result<(), String> {
        let runtime = runtime().ok_or("no threads to speak to it on")?;
        let gone = || "it ended as it was starting".to_owned();
        // It is tried until it lets something in. (A try that is turned
        // away is cut short: on some systems it is a second or more before
        // one says so itself.)
        let started = Instant::now();
        let shell = SocketAddr::from(([127, 0, 0, 1], ports[0]));
        while TcpStream::connect_timeout(&shell, Duration::from_millis(200)).is_err() {
            if handle.exited() {
                return Err(gone());
            }
            if started.elapsed() > START_WITHIN {
                return Err("it never listened".to_owned());
            }
            std::thread::sleep(TICK);
        }
        let at = |port: u16| format!("tcp://127.0.0.1:{port}");
        let (shell, iopub, control) = (at(ports[0]), at(ports[1]), at(ports[3]));
        let connecting = runtime.spawn(async move {
            let (mut to_shell, mut to_control) = (DealerSocket::new(), DealerSocket::new());
            to_shell.connect(&shell).await?;
            to_control.connect(&control).await?;
            let mut published = SubSocket::new();
            published.connect(&iopub).await?;
            published.subscribe("").await?;
            Ok::<_, ZmqError>((to_shell, to_control, published))
        });
        while !connecting.is_finished() {
            if handle.exited() || started.elapsed() > START_WITHIN {
                connecting.abort();
                return Err(gone());
            }
            std::thread::sleep(TICK);
        }
        let connected = runtime.block_on(connecting);
        let (shell, control, published) = connected
            .map_err(|e| format!("it could not be reached: {e}"))?
            .map_err(|e| format!("it could not be reached: {e}"))?;
        let (shell, from_shell) = shell.split();
        let (control, from_control) = control.split();
        (self.shell, self.control) = (Some(shell), Some(control));
        let listening =
            |from: Channel| (from, self.key.clone(), hearing.clone(), self.wanted.clone());
        let (from, key, heard, wanted) = listening(Channel::Shell);
        let shell = runtime.spawn(listen(from_shell, from, key, heard, wanted));
        let (from, key, heard, wanted) = listening(Channel::Control);
        let control = runtime.spawn(listen(from_control, from, key, heard, wanted));
        let (from, key, heard, wanted) = listening(Channel::Iopub);
        let iopub = runtime.spawn(listen(published, from, key, heard, wanted));
        self.listening = vec![shell, control, iopub];
        Ok(())
    }

    /// Wait until the kernel answers, and until what it publishes is heard
    /// here. It is asked what it is until both are so: what a kernel
    /// publishes before it has been told that someone is listening is
    /// never heard, and the first of what a block printed would be lost.
    fn wait_until_ready(&mut self, handle: &Handle) -> Result<(), String> {
        let started = Instant::now();
        let (mut answered, mut published) = (false, false);
        let mut asked: Option<Instant> = None;
        while !(answered && published) {
            if handle.exited() {
                return Err("it ended as it was starting".to_owned());
            }
            if started.elapsed() > START_WITHIN {
                return Err("it never answered".to_owned());
            }
            if asked.is_none_or(|at| at.elapsed() > ASK_AGAIN) {
                let ask = Message::new("kernel_info_request", &self.session, json!({}));
                self.send(Channel::Shell, &ask, Duration::from_secs(5))?;
                asked = Some(Instant::now());
            }
            match self.heard.recv_timeout(TICK) {
                Ok((Channel::Shell, answer)) => answered |= answer.kind() == "kernel_info_reply",
                Ok((Channel::Iopub, _)) => published = true,
                _ => {}
            }
        }
        Ok(())
    }

    /// Send the kernel a message, on its shell socket or its control one.
    fn send(&mut self, to: Channel, message: &Message, within: Duration) -> Result<(), String> {
        let runtime = runtime().ok_or("no threads to speak to the kernel on")?;
        let socket = match to {
            Channel::Control => self.control.as_mut(),
            _ => self.shell.as_mut(),
        };
        let socket = socket.ok_or("the kernel has not been reached")?;
        let mut frames = message.frames(&self.key).into_iter();
        let mut wire = ZmqMessage::from(frames.next().unwrap_or_default());
        for frame in frames {
            wire.push_back(frame.into());
        }
        // (Not for ever: a kernel that has gone takes nothing.)
        let sent = runtime.block_on(async {
            let sending = socket.send(wire);
            tokio::time::timeout(within, sending).await
        });
        match sent {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(format!("could not send to the kernel: {e}")),
            Err(_) => Err("the kernel is not taking what is sent to it".to_owned()),
        }
    }

    /// Whether its process has ended, while nothing was being run in it.
    fn gone(&mut self) -> bool {
        let ended = |child: &mut Child| !matches!(child.try_wait(), Ok(None));
        self.child.as_mut().is_none_or(ended)
    }

    /// Tell the kernel to leave off what it is doing, in the way it says
    /// it is to be told. Whether it could be.
    fn leave_off(&mut self) -> bool {
        if !self.spec.interrupt_by_message {
            return self.interrupt.signal();
        }
        let ask = Message::new("interrupt_request", &self.session, json!({}));
        self.send(Channel::Control, &ask, Duration::from_secs(1))
            .is_ok()
    }

    /// Run a block of code in the kernel, to its end. What it prints goes
    /// to `printed` as it comes; the pictures it shows, and a page of what
    /// else it shows, are left in `out`.
    fn run(&mut self, code: &str, handle: &Handle, printed: &Printed, out: &Path) -> Ran {
        let request = json!({
            "code": code,
            "silent": false,
            "store_history": true,
            "user_expressions": {},
            "allow_stdin": false,
            "stop_on_error": true,
        });
        let request = Message::new("execute_request", &self.session, request);
        let id = request.id().to_owned();
        // (What is left of what came of the last block is not this one's.)
        while self.heard.try_recv().is_ok() {}
        self.wanted.store(true, Ordering::Release);
        let mut showing = Showing {
            printed,
            out,
            mid_line: false,
            pictures: 0,
            pages: Vec::new(),
        };
        if let Err(why) = self.send(Channel::Shell, &request, Duration::from_secs(5)) {
            showing.block(&why);
            let alive = !handle.exited();
            return Ran { ok: false, alive };
        }
        // From here it can be told to leave off, and need not be ended.
        handle.can_leave_off();

        // A run is over when the request has been answered and the kernel
        // has said that it is idle again: by then everything the code
        // printed has been published.
        let (mut answer, mut idle) = (None::<bool>, false);
        let mut first_ending: Option<Instant> = None;
        let mut failed = false;
        // Whether what has been shown is to go when there is more to show.
        let mut clear = false;
        let mut told_to_leave_off: Option<Instant> = None;
        let mut alive = true;
        loop {
            match self.heard.recv_timeout(TICK) {
                Ok((Channel::Iopub, message)) if message.answers(&id) => {
                    let (kind, content) = (message.kind(), &message.content);
                    let more = matches!(kind, "stream" | "display_data" | "execute_result");
                    if (more || kind == "error") && std::mem::take(&mut clear) {
                        showing.clear();
                    }
                    match kind {
                        "stream" => showing.stream(content["text"].as_str().unwrap_or_default()),
                        "display_data" | "execute_result" => showing.display(&content["data"]),
                        "error" => {
                            failed = true;
                            showing.block(&traceback(content));
                        }
                        "clear_output" if content["wait"] == true => clear = true,
                        "clear_output" => showing.clear(),
                        "status" => idle |= content["execution_state"] == "idle",
                        _ => {}
                    }
                }
                Ok((Channel::Shell, message))
                    if message.answers(&id) && message.kind() == "execute_reply" =>
                {
                    let content = &message.content;
                    let ok = content["status"] == "ok";
                    // What it has to say besides: the page a question mark
                    // after a name asks for, and what went wrong where the
                    // kernel has not published that.
                    for page in content["payload"].as_array().into_iter().flatten() {
                        if let Some(text) = text_of(&page["data"]["text/plain"]) {
                            showing.block(&text);
                        }
                    }
                    if content["status"] == "error" && !failed {
                        showing.block(&traceback(content));
                    }
                    answer = Some(ok);
                }
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => alive = false,
            }
            if answer.is_some() && idle {
                break;
            }
            if answer.is_some() || idle {
                let since = first_ending.get_or_insert_with(Instant::now);
                if since.elapsed() > SETTLE_WITHIN {
                    break;
                }
            }
            if !alive || handle.exited() {
                alive = false;
                break;
            }
            // Told to stop, it is told to leave off; and ended if it
            // cannot be told, or does not.
            if handle.asked_to_leave_off() && told_to_leave_off.is_none() {
                told_to_leave_off = Some(Instant::now());
                if !self.leave_off() {
                    handle.stop();
                }
            }
            if told_to_leave_off.is_some_and(|at| at.elapsed() > LEAVE_OFF_WITHIN) {
                handle.stop();
            }
        }
        showing.finish();
        self.wanted.store(false, Ordering::Release);
        Ran {
            ok: alive && answer == Some(true),
            alive,
        }
    }
}

impl Drop for Kernel {
    fn drop(&mut self) {
        // It is asked to shut down, which a kernel behind a launcher hears
        // though the launcher is all that can be ended from here; given a
        // moment for that to be on its way; and ended, whatever it answers.
        if self.control.is_some()
            && let Some(runtime) = runtime()
        {
            let bye = Message::new(
                "shutdown_request",
                &self.session,
                json!({ "restart": false }),
            );
            if self
                .send(Channel::Control, &bye, Duration::from_millis(100))
                .is_ok()
            {
                runtime.block_on(async { tokio::time::sleep(Duration::from_millis(20)).await });
            }
        }
        if let Some(mut child) = self.child.take() {
            self.interrupt.end();
            let _ = child.kill();
            let _ = child.wait();
        }
        for listening in self.listening.drain(..) {
            listening.abort();
        }
        // (The sockets are let go of on the threads they are used on.)
        if let Some(runtime) = runtime() {
            let _on_them = runtime.enter();
            (self.shell, self.control) = (None, None);
        }
        let _ = std::fs::remove_file(&self.file);
    }
}

/// What went wrong, as a kernel says it: the traceback, or failing that
/// the name of the error and what it says.
fn traceback(content: &Value) -> String {
    let lines = content["traceback"].as_array();
    let lines: Vec<&str> = (lines.into_iter().flatten())
        .filter_map(Value::as_str)
        .collect();
    if !lines.is_empty() {
        return lines.join("\n");
    }
    let word = |name: &str| content[name].as_str().unwrap_or_default();
    format!("{}: {}", word("ename"), word("evalue"))
}

/// Whether the text a kernel sends beside something richer says only what
/// kind of thing that is, as `<IPython.core.display.HTML object>` does: the
/// one line a value is written as when nothing has said how to write it.
fn only_names(text: &str) -> bool {
    let text = text.trim();
    !text.contains('\n') && text.starts_with('<') && text.ends_with('>')
}

/// What a block has shown so far, as its kernel says it. What it printed
/// goes on to be shown as it comes; a picture is saved where a run's
/// pictures are looked for; and what can only be shown as HTML is kept for
/// a page, with the text the kernel sends with it (a table's rows, say)
/// shown in the note as well, unless it only names what the page is.
struct Showing<'a> {
    printed: &'a Printed,
    out: &'a Path,
    /// Whether the last of what was printed did not end its line.
    mid_line: bool,
    pictures: usize,
    pages: Vec<String>,
}

impl Showing<'_> {
    /// Text as the code printed it.
    fn stream(&mut self, text: &str) {
        if !text.is_empty() {
            self.printed.push(text.as_bytes());
            self.mid_line = !text.ends_with('\n');
        }
    }

    /// Text that stands by itself, on lines of its own: a value, or what
    /// went wrong.
    fn block(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if std::mem::take(&mut self.mid_line) {
            self.printed.push(b"\n");
        }
        self.printed.push(text.as_bytes());
        if !text.ends_with('\n') {
            self.printed.push(b"\n");
        }
    }

    /// Something shown, which a kernel offers in several ways at once: the
    /// richest of them that can be shown here is the one taken.
    fn display(&mut self, data: &Value) {
        const PICTURES: [(&str, &str); 5] = [
            ("image/png", "png"),
            ("image/jpeg", "jpg"),
            ("image/gif", "gif"),
            ("image/webp", "webp"),
            ("image/svg+xml", "svg"),
        ];
        for (kind, extension) in PICTURES {
            let Some(sent) = text_of(&data[kind]) else {
                continue;
            };
            // (A picture that is not itself text is sent as base64, which
            // may be broken into lines.)
            let bytes = match kind {
                "image/svg+xml" => Some(sent.into_bytes()),
                _ => {
                    let sent: String = sent.split_ascii_whitespace().collect();
                    base64::engine::general_purpose::STANDARD.decode(sent).ok()
                }
            };
            let file = self
                .out
                .join(format!("shown-{:03}.{extension}", self.pictures));
            if bytes.is_some_and(|bytes| std::fs::write(file, bytes).is_ok()) {
                self.pictures += 1;
                return;
            }
        }
        let page = text_of(&data["text/html"]);
        // (Beside a page, text that only names the kind of thing shown
        // says nothing the page does not: a table's text is kept.)
        let text = text_of(&data["text/plain"]);
        if let Some(text) = text.filter(|text| page.is_none() || !only_names(text)) {
            self.block(&text);
        }
        self.pages.extend(page);
    }

    /// The code has said to clear what it has shown, to show something in
    /// its place.
    fn clear(&mut self) {
        self.printed.clear();
        for picture in std::fs::read_dir(self.out).into_iter().flatten().flatten() {
            if picture.file_name().to_string_lossy().starts_with("shown-") {
                let _ = std::fs::remove_file(picture.path());
            }
        }
        (self.mid_line, self.pictures) = (false, 0);
        self.pages.clear();
    }

    /// The run is over: what could only be shown as HTML is left as one
    /// page, where the page of a run is looked for.
    fn finish(self) {
        if self.pages.is_empty() {
            return;
        }
        let page = format!(
            "<!doctype html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<title>Output</title>\n\
             </head>\n<body>\n{}\n</body>\n</html>\n",
            self.pages.join("\n")
        );
        let _ = std::fs::write(self.out.join(run::PAGE), page);
    }
}

/// Run a block in the note's kernel of a kind, starting it if it is not
/// running. What the block defines is there for the next block. Whether it
/// went well.
pub(crate) fn execute(
    job: &run::Job,
    spec: &Spec,
    kernels: &Kernels,
    handle: &Handle,
    printed: &Printed,
    out: &Path,
) -> Result<bool, String> {
    let mut kernels = kernels
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // One that has ended by itself since it was last used is not there.
    if kernels.get_mut(&spec.name).is_some_and(Kernel::gone) {
        kernels.remove(&spec.name);
    }
    if !kernels.contains_key(&spec.name) {
        let kernel = Kernel::start(spec, &job.folder, handle)?;
        kernels.insert(spec.name.clone(), kernel);
    }
    let Some(kernel) = kernels.get_mut(&spec.name) else {
        return Err(format!("no {} kernel to run in", spec.called()));
    };
    // Stopping the run for good ends the kernel: it is the same process.
    if let Some(child) = kernel.child.take() {
        handle.hold(child);
    }
    let ran = kernel.run(&job.code, handle, printed, out);
    let child = handle.lock().take();
    match ran.alive {
        true => kernel.child = child,
        false => {
            // It died or was ended; the next block starts another.
            if let Some(mut kernel) = kernels.remove(&spec.name) {
                kernel.child = child;
            }
            printed.push(format!("\n(the {} kernel ended)", spec.called()).as_bytes());
        }
    }
    Ok(ran.ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_signed_and_framed_as_jupyter_has_them() {
        // The HMAC-SHA256 of RFC 4231's second case, over one part and
        // over the same bytes in several.
        let expected = "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843";
        assert_eq!(sign(b"Jefe", &["what do ya want for nothing?"]), expected);
        assert_eq!(
            sign(b"Jefe", &["what do ya ", "want for ", "", "nothing?"]),
            expected
        );
        assert_eq!(sign(b"", &["anything"]), "", "no key, no signature");

        let key = b"a-key";
        let mut message = Message::new("execute_request", "a-session", json!({ "code": "1 + 1" }));
        assert_eq!(message.kind(), "execute_request");
        assert_eq!(message.header["session"], "a-session");
        assert_eq!(message.header["version"], PROTOCOL);
        assert!(!message.id().is_empty());
        let other = Message::new("execute_request", "a-session", json!({}));
        assert_ne!(message.id(), other.id(), "every message has its own id");

        // On the wire: whom it is for, the delimiter, the signature of the
        // four parts, and the parts.
        message.before = vec![b"someone".to_vec()];
        let frames = message.frames(key);
        assert_eq!(frames.len(), 7);
        assert_eq!(frames[0], b"someone");
        assert_eq!(frames[1], b"<IDS|MSG>");
        assert_eq!(frames[2], sign(key, &frames[3..]).into_bytes());
        assert_eq!(frames[4], b"{}", "it answers nothing");
        assert_eq!(frames[6], br#"{"code":"1 + 1"}"#);
        // And off it again, the same.
        assert_eq!(Message::from_frames(&frames, key), Ok(message.clone()));

        // What follows the parts is passed over; a message that is signed
        // with another key, or has been changed, or is not all there, is
        // not read.
        let mut longer = frames.clone();
        longer.push(b"a buffer".to_vec());
        assert_eq!(Message::from_frames(&longer, key), Ok(message.clone()));
        assert!(Message::from_frames(&frames, b"another-key").is_err());
        let mut changed = frames.clone();
        changed[6] = br#"{"code":"2 + 2"}"#.to_vec();
        assert!(Message::from_frames(&changed, key).is_err());
        assert!(Message::from_frames(&frames[..5], key).is_err());
        assert!(
            Message::from_frames(&frames[2..], key).is_err(),
            "no delimiter"
        );

        // An answer names what it answers.
        let mut answer = Message::new("execute_reply", "a-session", json!({ "status": "ok" }));
        answer.parent = message.header.clone();
        assert!(answer.answers(message.id()) && !answer.answers(other.id()));
        assert!(!message.answers(message.id()));
    }

    #[test]
    fn kernels_are_found_in_the_folders_jupyter_keeps_them_in() {
        let dir = tempfile::tempdir().unwrap();
        let spec = |folder: &str, name: &str, json: &str| {
            let kernel = dir.path().join(folder).join("kernels").join(name);
            std::fs::create_dir_all(&kernel).unwrap();
            std::fs::write(kernel.join("kernel.json"), json).unwrap();
        };
        spec(
            "own",
            "Python3",
            r#"{"argv": ["python", "-m", "ipykernel_launcher", "-f", "{connection_file}"],
                "display_name": "Python 3 (ipykernel)", "language": "python",
                "metadata": {"debugger": true}}"#,
        );
        spec(
            "own",
            "ir",
            r#"{"argv": ["R", "--slave", "-e", "IRkernel::main()", "--args", "{connection_file}"],
                "display_name": "R", "language": "R", "interrupt_mode": "signal",
                "env": {"R_LIBS": "there", "COUNT": 3}}"#,
        );
        spec(
            "shared",
            "python3",
            r#"{"argv": ["/usr/bin/python3"], "display_name": "Another", "language": "python"}"#,
        );
        spec(
            "shared",
            "xcpp17",
            r#"{"argv": ["xcpp", "-f", "{connection_file}"], "display_name": "C++17",
                "language": "C++17", "interrupt_mode": "message"}"#,
        );
        // What is not a kernel is passed over: no `kernel.json`, one that
        // cannot be read, one that does not say how to start anything.
        std::fs::create_dir_all(dir.path().join("own/kernels/empty")).unwrap();
        spec("own", "broken", "{ not json");
        spec("own", "idle", r#"{"argv": [], "language": "python"}"#);
        std::fs::write(dir.path().join("own/kernels/a-file"), "").unwrap();

        let folders = [
            dir.path().join("own/kernels"),
            dir.path().join("nowhere/kernels"),
            dir.path().join("shared/kernels"),
        ];
        let specs = specs_in(&folders);
        let names: Vec<&str> = specs.iter().map(|spec| spec.name.as_str()).collect();
        assert_eq!(names, ["ir", "python3", "xcpp17"]);
        let python = &specs[1];
        assert_eq!(
            python.display_name, "Python 3 (ipykernel)",
            "the first found"
        );
        assert_eq!(python.folder, dir.path().join("own/kernels/Python3"));
        assert_eq!(python.argv.len(), 5);
        assert_eq!(python.language, "python");
        assert!(!python.interrupt_by_message && python.env.is_empty());
        assert_eq!(
            specs[0].env,
            BTreeMap::from([("R_LIBS".into(), "there".into())])
        );
        assert!(specs[2].interrupt_by_message);

        // The kernel for a block: by the language the block is in, however
        // that is written; or by the kernel's own name.
        let found = |language: &str| for_language(&specs, language).map(|spec| spec.name.as_str());
        assert_eq!(found("python"), Some("python3"));
        assert_eq!(found("py"), Some("python3"));
        assert_eq!(found("Python3"), Some("python3"));
        assert_eq!(found("r"), Some("ir"));
        assert_eq!(found("ir"), Some("ir"));
        assert_eq!(found("cpp"), Some("xcpp17"));
        assert_eq!(found("c++"), Some("xcpp17"));
        assert_eq!(found("julia"), None);
        assert_eq!(found("output"), None);
        assert_eq!(found(""), None);
    }

    #[test]
    fn a_kernels_environment_takes_from_the_one_there_is() {
        let set_now = |name: &str| match name {
            "PATH" => Some("/usr/bin".to_owned()),
            "HOME" => Some("/home/me".to_owned()),
            _ => None,
        };
        let with = |value: &str| with_environment(value, &set_now);
        assert_eq!(with("plain"), "plain");
        assert_eq!(with("/kernel/bin:${PATH}"), "/kernel/bin:/usr/bin");
        assert_eq!(with("$HOME/lib:$PATH"), "/home/me/lib:/usr/bin");
        assert_eq!(with("caf\u{e9}$HOME \u{e9}"), "caf\u{e9}/home/me \u{e9}");
        // What names nothing that is set is left as it is written.
        assert_eq!(with("${UNSET}/x $NOR_THIS."), "${UNSET}/x $NOR_THIS.");
        assert_eq!(with("$PATHS"), "$PATHS");
        assert_eq!(
            with("cost $$5, 100$ and ${open"),
            "cost $5, 100$ and ${open"
        );
    }

    #[test]
    fn the_folders_looked_in_are_the_users_the_pythons_and_the_systems() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (home, roaming) = (root.join("home"), root.join("home").join("roaming"));
        let programs = root.join("python").join("Scripts");
        let listed = std::env::join_paths([root.join("mine"), root.join("theirs")]).unwrap();
        let path = std::env::join_paths([programs.clone(), PathBuf::from("relative")]).unwrap();
        let env = |name: &str| -> Option<OsString> {
            match name {
                "JUPYTER_PATH" => Some(listed.clone()),
                "HOME" | "USERPROFILE" => Some(home.clone().into()),
                "APPDATA" => Some(roaming.clone().into()),
                "VIRTUAL_ENV" => Some(root.join("venv").into()),
                "PATH" => Some(path.clone()),
                // (What is set to nothing is not set.)
                "JUPYTER_DATA_DIR" => Some(OsString::new()),
                _ => None,
            }
        };
        let folders = folders_given(&env);
        let at = |folder: PathBuf| {
            let folder = folder.join("kernels");
            let at = folders.iter().position(|found| *found == folder);
            at.unwrap_or_else(|| panic!("{} is not looked in: {folders:?}", folder.display()))
        };
        // Where the user says to look comes first, in the order said.
        assert_eq!(at(root.join("mine")), 0);
        assert_eq!(at(root.join("theirs")), 1);
        // Then Jupyter's own folder of the user's, and the folder Python
        // keeps what one user has installed in.
        let (own, pythons) = match cfg!(windows) {
            true => (roaming.join("jupyter"), roaming.join("Python")),
            false if cfg!(target_os = "macos") => {
                (home.join("Library/Jupyter"), home.join(".local"))
            }
            false => (home.join(".local/share/jupyter"), home.join(".local")),
        };
        let pythons = at(pythons.join("share").join("jupyter"));
        assert!(at(own) <= pythons && pythons <= 3);
        // Then the environment that is switched on, and what is beside the
        // programs on the PATH.
        let environment = at(root.join("venv").join("share").join("jupyter"));
        let beside = at(root.join("python").join("share").join("jupyter"));
        assert!(pythons < environment && environment < beside);
        assert!(beside < at(programs.join("share").join("jupyter")));
        assert!(!folders.iter().any(|folder| folder.starts_with("relative")));
        // Nothing is looked in twice.
        let mut once = folders.clone();
        once.sort();
        once.dedup();
        assert_eq!(once.len(), folders.len());

        // Told where Jupyter's own folder is, that is where it is.
        let told = |name: &str| -> Option<OsString> {
            match name {
                "JUPYTER_DATA_DIR" => Some(root.join("data").into()),
                "PYTHONUSERBASE" => Some(root.join("base").into()),
                _ => None,
            }
        };
        let folders = folders_given(&told);
        assert_eq!(folders[0], root.join("data").join("kernels"));
        assert_eq!(folders[1], root.join("base/share/jupyter").join("kernels"));
    }

    #[test]
    fn what_a_kernel_shows_is_text_pictures_and_a_page() {
        let out = tempfile::tempdir().unwrap();
        let printed = Printed::default();
        let mut showing = Showing {
            printed: &printed,
            out: out.path(),
            mid_line: false,
            pictures: 0,
            pages: Vec::new(),
        };
        // What is printed is as it was printed; a value is on a line of
        // its own, though what was printed before it did not end its line.
        showing.stream("no end");
        showing.display(&json!({ "text/plain": "42" }));
        showing.stream("after\n");
        assert_eq!(printed.text(), "no end\n42\nafter");

        // A picture is saved, and the text sent with it is not shown.
        let png = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG not really");
        let broken: String = format!("{}\n{}\n", &png[..8], &png[8..]);
        showing.display(&json!({ "image/png": broken, "text/plain": "<Figure>" }));
        showing.display(&json!({ "image/svg+xml": ["<svg>", "</svg>"], "text/plain": "<Svg>" }));
        assert_eq!(
            std::fs::read(out.path().join("shown-000.png")).unwrap(),
            b"\x89PNG not really"
        );
        assert_eq!(
            std::fs::read_to_string(out.path().join("shown-001.svg")).unwrap(),
            "<svg></svg>"
        );
        assert_eq!(printed.text(), "no end\n42\nafter");

        // HTML is kept for the page, and the text sent with it is shown.
        showing.display(&json!({ "text/html": "<table></table>", "text/plain": "a table" }));
        showing.display(&json!({ "text/html": "<b>bold</b>" }));
        assert_eq!(printed.text(), "no end\n42\nafter\na table");
        // Text that only names what the page is, is not: the page is it.
        let named = "<IPython.core.display.HTML object>";
        showing.display(&json!({ "text/html": "<i>named</i>", "text/plain": named }));
        assert_eq!(printed.text(), "no end\n42\nafter\na table");
        assert_eq!(showing.pages.len(), 3);
        // By itself it is all there is to show.
        showing.display(&json!({ "text/plain": "<a thing at 0x1>" }));
        assert!(printed.text().ends_with("a table\n<a thing at 0x1>"));
        // What went wrong is the traceback, or what there is to say.
        let wrong = json!({ "ename": "ZeroDivisionError", "evalue": "division by zero",
            "traceback": ["\u{1b}[31mTraceback\u{1b}[0m", "ZeroDivisionError: division by zero"] });
        showing.block(&traceback(&wrong));
        assert!(
            printed
                .text()
                .ends_with("0x1>\nTraceback\nZeroDivisionError: division by zero")
        );
        assert_eq!(
            traceback(&json!({ "ename": "E", "evalue": "why" })),
            "E: why"
        );
        showing.finish();
        let page = std::fs::read_to_string(out.path().join(run::PAGE)).unwrap();
        assert!(page.starts_with("<!doctype html>"), "{page}");
        assert!(page.contains("<table></table>\n<b>bold</b>"), "{page}");

        // Cleared, there is nothing: no text, no pictures, no page.
        let mut showing = Showing {
            printed: &printed,
            out: out.path(),
            mid_line: true,
            pictures: 2,
            pages: vec!["<p>".to_owned()],
        };
        showing.clear();
        assert_eq!(printed.text(), "");
        assert!(!out.path().join("shown-000.png").exists());
        assert!(!out.path().join("shown-001.svg").exists());
        assert!(showing.pages.is_empty() && showing.pictures == 0 && !showing.mid_line);
    }
}
