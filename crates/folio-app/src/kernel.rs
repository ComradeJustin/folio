//! Runs code in Jupyter kernels, persistent processes that keep definitions
//! between blocks and return rich output. Kernels are found by kernelspecs,
//! folders with a `kernel.json`, in the Jupyter data folders. Communication
//! uses ZeroMQ and the Jupyter message protocol, on shell, iopub and control
//! sockets. Each note has its own kernel, which the first run block starts and
//! the note close ends.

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

/// Cache lifetime of the kernel list. A new kernel appears without a restart,
/// and many blocks do not search the disk each time.
const FOUND_FOR: Duration = Duration::from_secs(5);

/// Maximum time for a kernel to listen and answer after start. Some kernels are
/// slow at their first start.
const START_WITHIN: Duration = Duration::from_secs(120);

/// Delay before the repeat of an unanswered request to a kernel at start.
const ASK_AGAIN: Duration = Duration::from_millis(250);

/// Interval between checks for kernel exit and for a stop request.
const TICK: Duration = Duration::from_millis(25);

/// Maximum time for an interrupt to take effect, before the kernel is stopped.
const LEAVE_OFF_WITHIN: Duration = Duration::from_secs(5);

/// Maximum wait for the second run-end event after the first: the execute reply
/// and the idle status.
const SETTLE_WITHIN: Duration = Duration::from_secs(2);

/// Version of the Jupyter message protocol.
const PROTOCOL: &str = "5.3";

/// Wire delimiter between the receiver frames and the message.
const DELIMITER: &[u8] = b"<IDS|MSG>";

// ---- the available kernels ---------------------------------------------------

/// A kernel that can start, with the data of its `kernel.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    /// Jupyter name of the kernel, which is the name of its folder.
    pub name: String,
    /// Folder that contains the `kernel.json`.
    pub folder: PathBuf,
    /// Start command, with `{connection_file}` in place of the connection file
    /// path.
    pub argv: Vec<String>,
    pub display_name: String,
    pub language: String,
    /// True if the kernel receives interrupts as a message, not a signal.
    pub interrupt_by_message: bool,
    /// Environment variables for the kernel.
    pub env: BTreeMap<String, String>,
}

impl Spec {
    /// Returns the kernel in `folder`, if its `kernel.json` gives a start
    /// command.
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

    /// Returns the display name, or the kernel name if the display name is
    /// empty.
    fn called(&self) -> &str {
        match self.display_name.as_str() {
            "" => &self.name,
            name => name,
        }
    }
}

/// Returns the kernel folders on this device, in search order.
pub fn folders() -> Vec<PathBuf> {
    folders_given(&|name| std::env::var_os(name))
}

/// Returns the kernel folders from the environment `env`, in search order. The
/// order is `JUPYTER_PATH`, user Jupyter and Python folders, the active
/// environment, folders near `PATH` entries, and system folders.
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
        // A framework Python keeps one folder for each version.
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
        // On Windows programs are in the environment folder or a subfolder,
        // elsewhere in a subfolder.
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

/// Returns the kernels in `folders`. For a duplicate name, the first folder
/// takes priority, as in Jupyter.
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

/// Returns the kernels on this device. The list is cached for `FOUND_FOR`.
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

/// Returns the canonical kernel language name for a language name or alias.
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

/// Returns the kernel for `language`: a kernel with that exact name, else the
/// first kernel for that language.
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

/// Returns the installed kernel for `language`, if any.
pub fn find(language: &str) -> Option<Spec> {
    for_language(&installed(), language).cloned()
}

// ---- messages ------------------------------------------------------------------

/// A message of the Jupyter protocol.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    /// Frames before the delimiter on the wire: the receiver, or the publish
    /// topic of the kernel.
    pub before: Vec<Vec<u8>>,
    pub header: Value,
    /// Header of the message that this message answers or comes from.
    pub parent: Value,
    pub metadata: Value,
    pub content: Value,
}

/// Returns the HMAC-SHA256 of the message parts under the connection key, in
/// hexadecimal. Returns an empty string if the key is empty.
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
    /// Returns a new message of type `kind` in `session`, with `content`.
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

    /// Returns the message type, for example `execute_request`, `stream` or
    /// `status`.
    pub fn kind(&self) -> &str {
        self.header["msg_type"].as_str().unwrap_or_default()
    }

    pub fn id(&self) -> &str {
        self.header["msg_id"].as_str().unwrap_or_default()
    }

    /// Returns true if the message answers the message `id`, or comes from it.
    pub fn answers(&self, id: &str) -> bool {
        self.parent["msg_id"].as_str() == Some(id)
    }

    /// Returns the wire frames of the message, signed with `key`. The frames
    /// are the receiver, the delimiter, the signature and the four JSON parts.
    pub fn frames(&self, key: &[u8]) -> Vec<Vec<u8>> {
        let parts = [&self.header, &self.parent, &self.metadata, &self.content]
            .map(|part| part.to_string().into_bytes());
        let mut frames = self.before.clone();
        frames.push(DELIMITER.to_vec());
        frames.push(sign(key, &parts).into_bytes());
        frames.extend(parts);
        frames
    }

    /// Parses a message from wire frames. Fails if a part is absent or the
    /// signature does not match `key`.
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

/// Returns the text of a display value, sent as one string or as an array of
/// lines.
fn text_of(sent: &Value) -> Option<String> {
    match sent {
        Value::String(text) => Some(text.clone()),
        Value::Array(lines) => lines.iter().map(Value::as_str).collect(),
        _ => None,
    }
}

// ---- how to stop a kernel ----------------------------------------------------

#[cfg(windows)]
mod system {
    //! On Windows, an event that the kernel receives at start interrupts the
    //! kernel. The kernel also receives a handle of this process, and ends when
    //! this process ends.

    use std::{ffi::c_void, process::Command};

    type RawHandle = *mut c_void;

    /// Access rules for a handle, and whether child processes inherit it.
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

    /// A system handle that a child process inherits. It is stored as a number,
    /// the form in which the kernel receives it.
    struct Inherited(usize);

    impl Inherited {
        /// Creates an event that is not set.
        fn event() -> Option<Inherited> {
            let attributes = SecurityAttributes {
                length: size_of::<SecurityAttributes>() as u32,
                descriptor: std::ptr::null_mut(),
                inherit: 1,
            };
            // SAFETY: the structure has the documented layout and lives longer
            // than the call.
            let event = unsafe { CreateEventW(&attributes, 0, 0, std::ptr::null()) };
            if event.is_null() {
                return None;
            }
            Some(Inherited(event as usize))
        }

        /// Returns an inheritable handle of this process.
        fn this_program() -> Option<Inherited> {
            let mut handle: RawHandle = std::ptr::null_mut();
            // SAFETY: the only pointer is to the output handle, which lives
            // longer than the call.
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
            // SAFETY: this code made the handle, and the handle is not closed
            // yet.
            unsafe { CloseHandle(self.0 as RawHandle) };
        }
    }

    /// Means to interrupt one kernel.
    pub struct Interrupt {
        event: Option<Inherited>,
        /// Handle of this process, held only until the kernel starts and has
        /// its own.
        this_program: Option<Inherited>,
    }

    impl Interrupt {
        /// Prepares a kernel command for interrupts, and for the kernel to end
        /// when this process ends.
        pub fn prepare(command: &mut Command) -> Interrupt {
            let (event, this_program) = (Inherited::event(), Inherited::this_program());
            if let Some(event) = &event {
                command.env("JPY_INTERRUPT_EVENT", event.0.to_string());
                // Old name of the variable, for older kernels.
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

        /// Releases the handle of this process after the kernel starts.
        pub fn started(&mut self, _process: u32) {
            drop(self.this_program.take());
        }

        /// Sends an interrupt to the kernel. Returns true if the event is set.
        pub fn signal(&self) -> bool {
            // SAFETY: this code made the event and does not close it while this
            // value holds it.
            let set = |event: &Inherited| unsafe { SetEvent(event.0 as RawHandle) } != 0;
            self.event.as_ref().is_some_and(set)
        }

        /// Ends all processes that the kernel started. On Windows this is a
        /// no-op, and the kernel process stops as any process.
        pub fn end(&self) {}
    }
}

#[cfg(not(windows))]
mod system {
    //! On other systems, `SIGINT` interrupts a kernel. The kernel starts in its
    //! own process group, as in Jupyter, so the signal reaches only the kernel
    //! and its children. `JPY_PARENT_PID` gives the kernel this process, and
    //! the kernel ends when this process ends.

    use std::{os::unix::process::CommandExt, process::Command};

    const SIGINT: i32 = 2;
    const SIGKILL: i32 = 9;

    unsafe extern "C" {
        fn kill(process: i32, signal: i32) -> i32;
    }

    /// Means to interrupt one kernel.
    pub struct Interrupt {
        process: Option<u32>,
    }

    impl Interrupt {
        /// Prepares a kernel command for interrupts, and for the kernel to end
        /// when this process ends.
        pub fn prepare(command: &mut Command) -> Interrupt {
            command.process_group(0);
            command.env("JPY_PARENT_PID", std::process::id().to_string());
            Interrupt { process: None }
        }

        /// Records the process id of the started kernel.
        pub fn started(&mut self, process: u32) {
            self.process = Some(process);
        }

        fn send(&self, signal: i32) -> bool {
            // SAFETY: a system call with two numbers. A negative id names the
            // process group of that leader.
            let sent = |process: u32| unsafe { kill(-(process as i32), signal) } == 0;
            self.process.is_some_and(sent)
        }

        /// Sends `SIGINT` to the kernel process group. Returns true if the
        /// signal is sent.
        pub fn signal(&self) -> bool {
            self.send(SIGINT)
        }

        /// Kills all processes in the kernel group. Call it before the wait for
        /// the kernel process, while the group id is still unique.
        pub fn end(&self) {
            self.send(SIGKILL);
        }
    }
}

// ---- a kernel that runs ------------------------------------------------------

/// Kernel socket that a message comes from or goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Channel {
    /// Socket for code to run, which also carries the answer.
    Shell,
    /// Socket for interrupt and shutdown requests.
    Control,
    /// Socket on which the kernel publishes the output of the code.
    Iopub,
}

/// Returns the shared two-thread runtime for all kernel sockets, or `None` if
/// it fails to build.
fn runtime() -> Option<&'static Runtime> {
    static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
    let made = RUNTIME.get_or_init(|| {
        let mut builder = tokio::runtime::Builder::new_multi_thread();
        builder.worker_threads(2).thread_name("folio-kernels");
        builder.enable_all().build().ok()
    });
    made.as_ref()
}

/// Forwards messages from one kernel socket while a receiver exists. Discards
/// published messages while `wanted` is false, so leftover output does not
/// reach the next block.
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
            // The kernel exit is detected from its process, not here.
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
}

/// Returns a kernelspec environment value with `${NAME}` and `$NAME` replaced
/// from the current environment, as in Jupyter. An unset name stays as written,
/// and `$$` becomes `$`.
fn with_environment(value: &str, set_now: &dyn Fn(&str) -> Option<String>) -> String {
    let named = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut said = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(at) = rest.find('$') {
        said.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        // The name, and the length of its full reference in the text.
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

/// Returns `count` local ports with no listener, for a kernel.
fn free_ports(count: usize) -> std::io::Result<Vec<u16>> {
    // Hold all listeners at once, so the ports are all different.
    let held: Vec<TcpListener> = (0..count)
        .map(|_| TcpListener::bind(("127.0.0.1", 0)))
        .collect::<Result<_, _>>()?;
    let ports = held.iter().map(|held| Ok(held.local_addr()?.port()));
    ports.collect()
}

/// Writes a file that only the user can read, because it contains a key.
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

/// A kernel started for a note.
pub struct Kernel {
    spec: Spec,
    /// Kernel process while no code runs. During a run, the run handle holds
    /// it.
    child: Option<Child>,
    /// Connection file that the kernel reads at start.
    file: PathBuf,
    key: Vec<u8>,
    session: String,
    shell: Option<DealerSendHalf>,
    control: Option<DealerSendHalf>,
    /// Messages from all kernel sockets, in arrival order.
    heard: Receiver<(Channel, Message)>,
    wanted: Arc<AtomicBool>,
    listening: Vec<JoinHandle<()>>,
    interrupt: system::Interrupt,
    /// Last stderr output of the kernel, which holds the reason for a failed
    /// start.
    said: Arc<Mutex<Vec<u8>>>,
}

/// The kernels of one note, by name.
pub type Kernels = Arc<Mutex<HashMap<String, Kernel>>>;

/// Result of a block run in a kernel.
struct Ran {
    ok: bool,
    /// True if the kernel process still exists.
    alive: bool,
}

impl Kernel {
    /// Starts a kernel in `folder` and waits for its answer. `handle` holds the
    /// process, so the user can stop the start.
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
            .map_err(|e| format!("folio cannot write {}: {e}", file.display()))?;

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

        // Read stderr for the whole run so the kernel never blocks on it, and
        // keep the last part.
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
                // The drop of the kernel ends its process, and stderr can hold
                // the reason for the failure.
                kernel.child = handle.lock().take();
                let called = spec.called();
                // A kernel that the user stopped during start did not fail.
                if handle.is_stopped() {
                    return Err(format!(
                        "(the {called} kernel was stopped during its start)"
                    ));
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

    /// Connects to the kernel sockets after the kernel listens on them.
    fn connect(
        &mut self,
        ports: &[u16],
        hearing: Sender<(Channel, Message)>,
        handle: &Handle,
    ) -> Result<(), String> {
        let runtime = runtime().ok_or("no threads to connect to it")?;
        let gone = || "it stopped during its start".to_owned();
        // Retry with a short timeout, because some systems report a refused
        // connection only after a second or more.
        let started = Instant::now();
        let shell = SocketAddr::from(([127, 0, 0, 1], ports[0]));
        while TcpStream::connect_timeout(&shell, Duration::from_millis(200)).is_err() {
            if handle.exited() {
                return Err(gone());
            }
            if started.elapsed() > START_WITHIN {
                return Err("it did not accept a connection".to_owned());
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
            .map_err(|e| format!("folio cannot connect to it: {e}"))?
            .map_err(|e| format!("folio cannot connect to it: {e}"))?;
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

    /// Waits until the kernel answers on the shell socket and its iopub
    /// messages arrive. Repeats the info request until both hold, because the
    /// kernel drops published messages before a subscriber connects.
    fn wait_until_ready(&mut self, handle: &Handle) -> Result<(), String> {
        let started = Instant::now();
        let (mut answered, mut published) = (false, false);
        let mut asked: Option<Instant> = None;
        while !(answered && published) {
            if handle.exited() {
                return Err("it stopped during its start".to_owned());
            }
            if started.elapsed() > START_WITHIN {
                return Err("it did not send a reply".to_owned());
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

    /// Sends a message to the kernel on the shell or control socket. Fails if
    /// the send takes longer than `within`.
    fn send(&mut self, to: Channel, message: &Message, within: Duration) -> Result<(), String> {
        let runtime = runtime().ok_or("no threads to connect to the kernel")?;
        let socket = match to {
            Channel::Control => self.control.as_mut(),
            _ => self.shell.as_mut(),
        };
        let socket = socket.ok_or("folio is not connected to the kernel")?;
        let mut frames = message.frames(&self.key).into_iter();
        let mut wire = ZmqMessage::from(frames.next().unwrap_or_default());
        for frame in frames {
            wire.push_back(frame.into());
        }
        // Limit the wait, because a kernel that is gone accepts nothing.
        let sent = runtime.block_on(async {
            let sending = socket.send(wire);
            tokio::time::timeout(within, sending).await
        });
        match sent {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(format!("folio cannot send the message to the kernel: {e}")),
            Err(_) => Err("the kernel does not accept the message".to_owned()),
        }
    }

    /// Returns true if the kernel process ended while no code ran.
    fn gone(&mut self) -> bool {
        let ended = |child: &mut Child| !matches!(child.try_wait(), Ok(None));
        self.child.as_mut().is_none_or(ended)
    }

    /// Interrupts the kernel by the method its spec gives. Returns true if the
    /// interrupt is sent.
    fn leave_off(&mut self) -> bool {
        if !self.spec.interrupt_by_message {
            return self.interrupt.signal();
        }
        let ask = Message::new("interrupt_request", &self.session, json!({}));
        self.send(Channel::Control, &ask, Duration::from_secs(1))
            .is_ok()
    }

    /// Runs a block of code in the kernel to its end. Printed text goes to
    /// `printed` on arrival, and pictures and an HTML page go to `out`.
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
        // Discard leftover messages from the last block.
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
        // From here the run accepts an interrupt, and a stop does not need to
        // kill the kernel.
        handle.can_leave_off();

        // A run ends after the execute reply and the idle status, when all
        // output of the code is published.
        let (mut answer, mut idle) = (None::<bool>, false);
        let mut first_ending: Option<Instant> = None;
        let mut failed = false;
        // True if the next output replaces the shown output.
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
                    // Show payload pages, as from `?` after a name, and an
                    // error that the kernel did not publish.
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
            // On a stop request, interrupt the kernel, and kill it if the
            // interrupt fails or times out.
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
        // Request shutdown first, because a kill reaches only the launcher, not
        // a kernel behind it.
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
        // Drop the sockets on the runtime threads that use them.
        if let Some(runtime) = runtime() {
            let _on_them = runtime.enter();
            (self.shell, self.control) = (None, None);
        }
        let _ = std::fs::remove_file(&self.file);
    }
}

/// Returns the error text of a kernel reply: the traceback, else the error name
/// and value.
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

/// Returns true if the plain text only names the type of a rich value, for
/// example `<IPython.core.display.HTML object>`.
fn only_names(text: &str) -> bool {
    let text = text.trim();
    !text.contains('\n') && text.starts_with('<') && text.ends_with('>')
}

/// Output of a block so far: printed text, saved pictures, and HTML for one
/// page.
struct Showing<'a> {
    printed: &'a Printed,
    out: &'a Path,
    /// True if the last printed text does not end its line.
    mid_line: bool,
    pictures: usize,
    pages: Vec<String>,
}

impl Showing<'_> {
    /// Adds printed text to the output.
    fn stream(&mut self, text: &str) {
        if !text.is_empty() {
            self.printed.push(text.as_bytes());
            self.mid_line = !text.ends_with('\n');
        }
    }

    /// Adds text on lines of its own, for a value or an error.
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

    /// Adds a display value in the richest of its formats that the output
    /// supports.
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
            // Binary pictures arrive as base64, which can contain line breaks.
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
        // Beside a page, drop text that only names the type, but keep the text
        // of a table.
        let text = text_of(&data["text/plain"]);
        if let Some(text) = text.filter(|text| page.is_none() || !only_names(text)) {
            self.block(&text);
        }
        self.pages.extend(page);
    }

    /// Deletes the shown output and its pictures, for new output in its place.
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

    /// Writes the HTML output of the run as one page, at the page location of
    /// the run.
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

/// Runs a block in the note's kernel of `spec`, and starts the kernel if
/// needed. Returns true if the block succeeds.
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
    // Remove a kernel that ended after its last use.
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
    // A stop ends the kernel too, because the run and the kernel are one
    // process.
    if let Some(child) = kernel.child.take() {
        handle.hold(child);
    }
    let ran = kernel.run(&job.code, handle, printed, out);
    let child = handle.lock().take();
    match ran.alive {
        true => kernel.child = child,
        false => {
            // The kernel died or was killed, and the next block starts a new
            // one.
            if let Some(mut kernel) = kernels.remove(&spec.name) {
                kernel.child = child;
            }
            printed.push(format!("\n(the {} kernel stopped)", spec.called()).as_bytes());
        }
    }
    Ok(ran.ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_signed_and_framed_as_jupyter_has_them() {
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

        message.before = vec![b"someone".to_vec()];
        let frames = message.frames(key);
        assert_eq!(frames.len(), 7);
        assert_eq!(frames[0], b"someone");
        assert_eq!(frames[1], b"<IDS|MSG>");
        assert_eq!(frames[2], sign(key, &frames[3..]).into_bytes());
        assert_eq!(frames[4], b"{}", "it answers nothing");
        assert_eq!(frames[6], br#"{"code":"1 + 1"}"#);
        assert_eq!(Message::from_frames(&frames, key), Ok(message.clone()));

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
        assert_eq!(at(root.join("mine")), 0);
        assert_eq!(at(root.join("theirs")), 1);
        let (own, pythons) = match cfg!(windows) {
            true => (roaming.join("jupyter"), roaming.join("Python")),
            false if cfg!(target_os = "macos") => {
                (home.join("Library/Jupyter"), home.join(".local"))
            }
            false => (home.join(".local/share/jupyter"), home.join(".local")),
        };
        let pythons = at(pythons.join("share").join("jupyter"));
        assert!(at(own) <= pythons && pythons <= 3);
        let environment = at(root.join("venv").join("share").join("jupyter"));
        let beside = at(root.join("python").join("share").join("jupyter"));
        assert!(pythons < environment && environment < beside);
        assert!(beside < at(programs.join("share").join("jupyter")));
        assert!(!folders.iter().any(|folder| folder.starts_with("relative")));
        let mut once = folders.clone();
        once.sort();
        once.dedup();
        assert_eq!(once.len(), folders.len());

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
        showing.stream("no end");
        showing.display(&json!({ "text/plain": "42" }));
        showing.stream("after\n");
        assert_eq!(printed.text(), "no end\n42\nafter");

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

        showing.display(&json!({ "text/html": "<table></table>", "text/plain": "a table" }));
        showing.display(&json!({ "text/html": "<b>bold</b>" }));
        assert_eq!(printed.text(), "no end\n42\nafter\na table");
        let named = "<IPython.core.display.HTML object>";
        showing.display(&json!({ "text/html": "<i>named</i>", "text/plain": named }));
        assert_eq!(printed.text(), "no end\n42\nafter\na table");
        assert_eq!(showing.pages.len(), 3);
        showing.display(&json!({ "text/plain": "<a thing at 0x1>" }));
        assert!(printed.text().ends_with("a table\n<a thing at 0x1>"));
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
