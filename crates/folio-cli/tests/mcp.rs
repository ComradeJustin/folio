use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

use serde_json::{Value, json};
use tempfile::TempDir;

struct Agent {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next: u64,
}

impl Agent {
    fn connect(vault: &Path, named: &str) -> Agent {
        let mut child = Command::new(env!("CARGO_BIN_EXE_folio"))
            .arg("--vault")
            .arg(vault)
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let (stdin, stdout) = (child.stdin.take(), child.stdout.take().unwrap());
        let mut agent = Agent {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next: 1,
        };
        let hello = agent.ask(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": named, "version": "1.0" },
            }),
        );
        assert_eq!(hello["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(hello["result"]["serverInfo"]["name"], "folio");
        assert!(hello["result"]["capabilities"]["tools"].is_object());
        agent.say(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        agent
    }

    fn say(&mut self, message: Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{message}").unwrap();
        stdin.flush().unwrap();
    }

    fn ask(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.say(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        let answer: Value = serde_json::from_str(&line).expect("an answer on one line");
        assert_eq!(answer["id"], id, "{answer}");
        assert_eq!(answer["jsonrpc"], "2.0");
        answer
    }

    fn tool(&mut self, name: &str, arguments: Value) -> (String, bool) {
        let answer = self.ask(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        let result = &answer["result"];
        let text = result["content"][0]["text"].as_str();
        let text = text.unwrap_or_else(|| panic!("no text in {answer}"));
        (text.to_owned(), result["isError"] == true)
    }

    fn does(&mut self, name: &str, arguments: Value) -> String {
        let (text, failed) = self.tool(name, arguments);
        assert!(!failed, "{name} failed: {text}");
        text
    }

    fn leave(mut self) {
        drop(self.stdin.take());
        assert!(self.child.wait().unwrap().success());
    }
}

fn vault(notes: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().unwrap();
    let made = Command::new(env!("CARGO_BIN_EXE_folio"))
        .arg("init")
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(made.status.success());
    for (path, text) in notes {
        let file = dir.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    dir
}

fn read(dir: &TempDir, path: &str) -> String {
    std::fs::read_to_string(dir.path().join(path)).unwrap()
}

#[test]
fn an_agent_reads_and_writes_the_vault() {
    let dir = vault(&[
        ("index.md", "# Index\n\nSee [[Plan]] for what is next.\n"),
        (
            "work/Plan.md",
            "---\ntags: [work]\n---\n# The plan\n\n- [ ] write the report\n- [ ] send it\n",
        ),
    ]);
    let mut agent = Agent::connect(dir.path(), "Test Agent");

    let listed = agent.ask("tools/list", json!({}));
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    for wanted in [
        "list_notes",
        "read_note",
        "search_notes",
        "edit_note",
        "move_note",
    ] {
        assert!(names.contains(&wanted), "no {wanted} in {names:?}");
    }
    assert_eq!(agent.ask("ping", json!({}))["result"], json!({}));

    let notes = agent.does("list_notes", json!({}));
    assert_eq!(
        notes,
        "index.md  \u{2014} Index\nwork/Plan.md  \u{2014} The plan  #work"
    );
    assert_eq!(
        agent.does("list_notes", json!({ "label": "#work" })),
        "work/Plan.md  \u{2014} The plan  #work"
    );
    assert_eq!(
        agent.does("list_notes", json!({ "folder": "nowhere" })),
        "There are no notes."
    );
    let plan = agent.does("read_note", json!({ "path": "work/Plan.md" }));
    assert!(plan.ends_with("- [ ] write the report\n- [ ] send it\n"));
    assert_eq!(
        agent.does(
            "read_note",
            json!({"path": "index.md", "start_line": 3, "max_lines": 1, "numbered": true})
        ),
        "    3  See [[Plan]] for what is next."
    );
    let numbered = agent.does("read_note", json!({ "path": "index.md", "numbered": true }));
    assert!(numbered.starts_with("    1  # Index\n"), "{numbered}");
    assert_eq!(
        agent.does("search_notes", json!({ "query": "report" })),
        "work/Plan.md:6: - [ ] write the report"
    );
    assert_eq!(
        agent.does("backlinks", json!({ "path": "work/Plan.md" })),
        "index.md:3: See [[Plan]] for what is next."
    );
    assert_eq!(agent.does("list_labels", json!({})), "#work  1");

    agent.does(
        "edit_note",
        json!({ "path": "work/Plan.md", "old_text": "- [ ] write the report", "new_text": "- [x] write the report" }),
    );
    agent.does(
        "append_to_note",
        json!({ "path": "work/Plan.md", "text": "- [ ] file it" }),
    );
    assert!(
        read(&dir, "work/Plan.md")
            .ends_with("- [x] write the report\n- [ ] send it\n- [ ] file it\n")
    );
    agent.does(
        "create_note",
        json!({ "path": "work/Report", "text": "# Report\n\nDone, per [[Plan]].\n" }),
    );
    assert_eq!(
        read(&dir, "work/Report.md"),
        "# Report\n\nDone, per [[Plan]].\n"
    );

    let (said, failed) = agent.tool(
        "edit_note",
        json!({ "path": "work/Plan.md", "old_text": "- [ ]", "new_text": "- [x]" }),
    );
    assert!(failed && said.contains("occurs 2 times"), "{said}");
    let (said, failed) = agent.tool("read_note", json!({ "path": "missing.md" }));
    assert!(failed && said.contains("missing.md"), "{said}");
    let (said, failed) = agent.tool("read_note", json!({}));
    assert!(failed && said.contains("needs \"path\""), "{said}");
    let changed = agent.does(
        "edit_note",
        json!({ "path": "work/Plan.md", "old_text": "- [ ]", "new_text": "- [x]", "replace_all": true }),
    );
    assert!(changed.contains("2 places"), "{changed}");

    agent.does(
        "move_note",
        json!({ "from": "work/Plan.md", "to": "archive/Roadmap" }),
    );
    assert_eq!(
        read(&dir, "index.md"),
        "# Index\n\nSee [[Roadmap]] for what is next.\n"
    );
    assert_eq!(
        read(&dir, "work/Report.md"),
        "# Report\n\nDone, per [[Roadmap]].\n"
    );
    assert!(dir.path().join("archive/Roadmap.md").exists());

    agent.does("delete_note", json!({ "path": "work/Report.md" }));
    assert!(!dir.path().join("work/Report.md").exists());
    assert_eq!(agent.does("list_trash", json!({})), "work/Report.md");
    assert_eq!(
        agent.does("restore_note", json!({ "path": "work/Report.md" })),
        "folio restored work/Report.md."
    );
    assert!(dir.path().join("work/Report.md").exists());

    let mut writer = Agent::connect(dir.path(), "writer");
    let scratch = "scratch.md";
    writer.does("create_note", json!({ "path": scratch, "text": "old" }));
    assert_eq!(agent.does("read_note", json!({ "path": scratch })), "old");
    writer.does("delete_note", json!({ "path": scratch }));
    writer.does("create_note", json!({ "path": scratch, "text": "α猫 α猫" }));
    agent.does(
        "edit_note",
        json!({ "path": scratch, "old_text": "猫", "new_text": "犬", "replace_all": true }),
    );
    assert_eq!(read(&dir, scratch), "α犬 α犬");
    writer.leave();

    let history = agent.does("note_history", json!({ "path": "archive/Roadmap.md" }));
    assert!(history.contains("test-agent"), "{history}");

    let unknown = agent.ask(
        "tools/call",
        json!({ "name": "no_such_tool", "arguments": {} }),
    );
    assert_eq!(unknown["error"]["code"], -32602);
    let unknown = agent.ask("no/such/method", json!({}));
    assert_eq!(unknown["error"]["code"], -32601);
    agent.leave();

    let mut agent = Agent::connect(dir.path(), "another");
    let notes = agent.does("list_notes", json!({ "folder": "archive" }));
    assert_eq!(notes, "archive/Roadmap.md  \u{2014} The plan  #work");
    agent.leave();
}

fn running(id: u32) -> bool {
    let (program, args) = match cfg!(windows) {
        true => (
            "tasklist",
            vec!["/NH".to_owned(), "/FI".to_owned(), format!("PID eq {id}")],
        ),
        false => ("kill", vec!["-0".to_owned(), id.to_string()]),
    };
    let Ok(ran) = std::process::Command::new(program).args(args).output() else {
        return false;
    };
    match cfg!(windows) {
        true => String::from_utf8_lossy(&ran.stdout).contains(&format!(" {id} ")),
        false => ran.status.success(),
    }
}

#[test]
fn a_guard_ends_what_it_guards_when_whoever_started_it_goes() {
    use std::process::{Command, Stdio};

    let dir = tempfile::tempdir().unwrap();
    folio_core::Vault::init(dir.path()).unwrap();
    let folio = env!("CARGO_BIN_EXE_folio");
    // The daemon runs until it is stopped, in its own process group, as an
    // agent does.
    let mut daemon = Command::new(folio);
    daemon.arg("--vault").arg(dir.path()).arg("daemon");
    daemon
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut daemon, 0);
    let mut daemon = daemon.spawn().unwrap();

    let mut guard = Command::new(folio)
        .args(["guard", &daemon.id().to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(running(daemon.id()), "it stands by while it is held");
    assert!(guard.try_wait().unwrap().is_none());

    // The dropped stdin acts as a killed parent: the pipe end closes in the
    // same way.
    drop(guard.stdin.take());
    assert!(guard.wait().unwrap().success());
    let _ = daemon.wait();
    assert!(!running(daemon.id()), "what it guarded was ended");
}
