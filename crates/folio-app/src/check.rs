//! Looking a note's code over for mistakes, as it is written.
//!
//! Python is read (never run) by a Python that is kept going for the
//! purpose: what will not parse, names used that nothing in the note
//! defines, and things imported and never used. The blocks of a note are
//! taken together, as they are when they run: one may use what another
//! defines. JavaScript is given to `node --check`. And the note itself is
//! looked at for blocks that are opened and never closed.
//!
//! The same reading says what names there are to suggest while typing: what
//! the note's code defines, and what is in the things it imports.
//!
//! All of it happens on a thread of its own, a moment after the typing
//! stops, so that nothing waits for it.

use std::{
    collections::{BTreeMap, HashMap},
    io::{BufRead, BufReader, Write},
    ops::Range,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Stdio},
    sync::{
        Arc,
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    time::Duration,
};

use folio_core::DocId;

use crate::{
    markdown::{Block as Structure, skip_line},
    run,
};

/// How long the typing has to have stopped before the note is looked over.
const PAUSE: Duration = Duration::from_millis(250);

/// Something found wrong with a note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// The line of the note it is on.
    pub line: usize,
    /// Where on the line, in characters. May be empty: at the end of a line,
    /// say.
    pub columns: Range<usize>,
    pub message: String,
    /// Whether it only looks wrong. What is not a warning will not run.
    pub warning: bool,
}

/// The names in a note's code, for suggesting them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Names {
    /// What the note's Python defines, with what kind of thing each is.
    pub defined: Vec<(String, String)>,
    /// What is in the things it imports, by the name they are imported
    /// under: `np` has `array`, `linspace` and the rest.
    pub members: BTreeMap<String, Vec<String>>,
}

/// What looking over a note found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub doc: DocId,
    /// Which text of the note was looked at.
    pub revision: u64,
    pub problems: Vec<Problem>,
    pub names: Names,
}

struct Request {
    doc: DocId,
    revision: u64,
    text: String,
    /// The folder the note is in, which its code runs in.
    folder: PathBuf,
    /// The Pythons to try, in order.
    python: Vec<String>,
}

/// The thread that looks notes over.
pub struct Checker {
    requests: Sender<Request>,
    reports: Receiver<Report>,
}

impl Checker {
    /// `waker` is called, from the checker's thread, when a report is ready.
    pub fn start(waker: Arc<dyn Fn() + Send + Sync>) -> Checker {
        let (requests, asked) = channel::<Request>();
        let (found, reports) = channel();
        std::thread::spawn(move || {
            let mut tools = Tools::default();
            while let Ok(mut request) = asked.recv() {
                // While the typing goes on, wait; then look at what is
                // there at the end of it.
                loop {
                    match asked.recv_timeout(PAUSE) {
                        Ok(newer) => request = newer,
                        Err(RecvTimeoutError::Timeout) => break,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
                let (problems, names) = tools.examine(&request);
                let report = Report {
                    doc: request.doc,
                    revision: request.revision,
                    problems,
                    names,
                };
                if found.send(report).is_err() {
                    return;
                }
                waker();
            }
        });
        Checker { requests, reports }
    }

    /// Ask for a note to be looked over. An earlier asking that has not been
    /// started on is forgotten.
    pub fn check(
        &self,
        doc: DocId,
        revision: u64,
        text: String,
        folder: PathBuf,
        python: Vec<String>,
    ) {
        let _ = self.requests.send(Request {
            doc,
            revision,
            text,
            folder,
            python,
        });
    }

    /// The reports that have come in since the last call.
    pub fn take(&self) -> Vec<Report> {
        self.reports.try_iter().collect()
    }
}

/// What the note's own structure has wrong with it: a block of code or of
/// math that is opened and never closed swallows the rest of the note.
pub fn structure(lines: &[&str]) -> Vec<Problem> {
    let mut block = Structure::default();
    let (mut code_from, mut math_from) = (0, 0);
    for (index, line) in lines.iter().enumerate() {
        let (code, math) = (block.in_code(), block.in_math());
        skip_line(line, &mut block);
        if !code && block.in_code() {
            code_from = index;
        }
        if !math && block.in_math() {
            math_from = index;
        }
    }
    let unclosed = |line: usize, what: &str| Problem {
        line,
        columns: 0..lines[line].chars().count().max(1),
        message: format!("This block of {what} is never closed"),
        warning: false,
    };
    let mut problems = Vec::new();
    if block.in_code() {
        problems.push(unclosed(code_from, "code"));
    }
    if block.in_math() {
        problems.push(unclosed(math_from, "math"));
    }
    problems
}

/// What reads Python: the script is given the blocks of a note as a line of
/// JSON, and answers with a line of JSON.
const PYTHON_CHECK: &str = r#"
import sys

# Nothing beside the note is read as a module. Python looks first in the
# folder it is started in, which is the note's: a file there with the name
# of a module of Python's own (json.py) would be run in that module's place,
# here or when what the code imports is looked inside, by a note that was
# only shown. (`sys` is part of Python itself, and cannot be stood in for.)
sys.path[:] = [place for place in sys.path if place not in ("", ".")]

import os, json, ast, builtins, importlib, importlib.util, types

# What is said here goes to the program that asked; anything a module prints
# while it is imported goes nowhere.
out = os.fdopen(os.dup(1), "w", encoding="utf-8")
nowhere = os.open(os.devnull, os.O_WRONLY)
os.dup2(nowhere, 1)
os.dup2(nowhere, 2)
sys.stdout = sys.stderr = open(os.devnull, "w")

KNOWN = set(dir(builtins)) | {
    "__name__", "__file__", "__doc__", "__builtins__", "__spec__",
    "__package__", "__loader__", "__annotations__", "__dict__",
}
NOT_THESE = {"antigravity", "this", "__hello__", "__phello__"}
inside = {}

def column(line, byte):
    return len(line.encode("utf-8")[:byte].decode("utf-8", "replace"))

def installed(name):
    # A module that came with Python or was installed, which importing does
    # no more than load; not a script of the user's own, which it would run.
    top = name.split(".")[0]
    if top in NOT_THESE:
        return False
    if top in sys.builtin_module_names or top in getattr(sys, "stdlib_module_names", ()):
        return True
    try:
        spec = importlib.util.find_spec(top)
    except BaseException:
        return False
    if spec is None:
        return False
    places = list(spec.submodule_search_locations or []) + [spec.origin or ""]
    return any("site-packages" in place or "dist-packages" in place for place in places)

def public(thing):
    return sorted(name for name in dir(thing) if not name.startswith("_"))

def look_in(module, name):
    key = (module, name)
    if key in inside:
        return inside[key]
    found = None
    if installed(module):
        try:
            thing = None
            if name is not None:
                try:
                    thing = importlib.import_module(module + "." + name)
                except ImportError:
                    thing = getattr(importlib.import_module(module), name)
            else:
                thing = importlib.import_module(module)
            if isinstance(thing, (types.ModuleType, type)):
                found = thing
        except BaseException:
            found = None
    inside[key] = found
    return found

def read(blocks):
    problems, trees = [], []
    for index, code in enumerate(blocks):
        try:
            trees.append((index, ast.parse(code, "<block>"), code.split("\n")))
        except SyntaxError as error:
            line = max((error.lineno or 1) - 1, 0)
            start = max((error.offset or 1) - 1, 0)
            end = start + 1
            if getattr(error, "end_lineno", None) == error.lineno:
                end = max((getattr(error, "end_offset", 0) or 0) - 1, end)
            problems.append([index, line, start, end, error.msg or "this is not Python", False])
        except BaseException as error:
            problems.append([index, 0, 0, 1, str(error) or "this cannot be read", False])

    bound, used, loads, imports = set(), set(), [], []
    star = False
    defined = {}
    for index, tree, lines in trees:
        for node in ast.walk(tree):
            if isinstance(node, ast.Name):
                if isinstance(node.ctx, ast.Load):
                    used.add(node.id)
                    loads.append((node, index, lines))
                else:
                    bound.add(node.id)
            elif isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
                bound.add(node.name)
            elif isinstance(node, ast.arg):
                bound.add(node.arg)
            elif isinstance(node, ast.Import):
                for alias in node.names:
                    name = alias.asname or alias.name.split(".")[0]
                    module = alias.name if alias.asname else alias.name.split(".")[0]
                    bound.add(name)
                    imports.append((name, module, None, node, index, lines))
                    if not alias.asname and "." in alias.name:
                        imports.append((alias.name, alias.name, None, None, index, lines))
            elif isinstance(node, ast.ImportFrom):
                for alias in node.names:
                    if alias.name == "*":
                        star = True
                        continue
                    name = alias.asname or alias.name
                    bound.add(name)
                    if node.module == "__future__":
                        used.add(name)
                    module = node.module if node.level == 0 else None
                    imports.append((name, module, alias.name, node, index, lines))
            elif isinstance(node, ast.ExceptHandler) and node.name:
                bound.add(node.name)
            elif isinstance(node, (ast.Global, ast.Nonlocal)):
                bound.update(node.names)
            else:
                for field in ("name", "rest"):
                    name = getattr(node, field, None)
                    if type(node).__name__.startswith("Match") and isinstance(name, str):
                        bound.add(name)
        for node in tree.body:
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
                names = [arg.arg for arg in node.args.posonlyargs + node.args.args]
                defined[node.name] = "function(" + ", ".join(names) + ")"
            elif isinstance(node, ast.ClassDef):
                defined[node.name] = "class"
            elif isinstance(node, (ast.Assign, ast.AnnAssign, ast.AugAssign)):
                targets = node.targets if isinstance(node, ast.Assign) else [node.target]
                for target in targets:
                    for name in ast.walk(target):
                        if isinstance(name, ast.Name):
                            defined.setdefault(name.id, "variable")

    if not star:
        for node, index, lines in loads:
            if node.id in bound or node.id in KNOWN:
                continue
            line = node.lineno - 1
            start = column(lines[line], node.col_offset)
            message = "'%s' is not defined anywhere in this note" % node.id
            problems.append([index, line, start, start + len(node.id), message, True])

    members = {}
    for name, module, attribute, node, index, lines in imports:
        if node is not None and name not in used:
            line = node.lineno - 1
            start = column(lines[line], node.col_offset)
            end = len(lines[line])
            if getattr(node, "end_lineno", None) == node.lineno:
                end = column(lines[line], node.end_col_offset)
            message = "'%s' is imported and never used" % name
            problems.append([index, line, start, end, message, True])
        if "." not in name:
            defined.setdefault(name, "from " + module if attribute and module else "module")
        thing = look_in(module, attribute) if module else None
        if thing is None:
            continue
        members[name] = public(thing)
        if isinstance(thing, types.ModuleType):
            # What is in the modules inside it that are loaded already.
            count = 0
            for inner in members[name]:
                part = getattr(thing, inner, None)
                within = isinstance(part, types.ModuleType) and getattr(
                    part, "__name__", ""
                ).startswith(thing.__name__ + ".")
                if within and count < 40:
                    members[name + "." + inner] = public(part)
                    count += 1

    problems.sort(key=lambda found: (found[0], found[1], found[2]))
    return {"problems": problems, "names": sorted(defined.items()), "members": members}

for line in sys.stdin:
    try:
        answer = read(json.loads(line)["blocks"])
    except BaseException as error:
        answer = {"problems": [], "names": [], "members": {}, "failed": str(error)}
    out.write(json.dumps(answer) + "\n")
    out.flush()
"#;

/// A Python kept going to read code with.
struct Reader {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Drop for Reader {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Reader {
    fn start(programs: &[String], folder: &Path) -> Option<Reader> {
        programs.iter().find_map(|program| {
            let mut child = run::quiet(program)
                .args(["-u", "-c", PYTHON_CHECK])
                .current_dir(folder)
                .env("PYTHONIOENCODING", "utf-8")
                .env("PYTHONUTF8", "1")
                .env("MPLBACKEND", "Agg")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;
            let (stdin, stdout) = (child.stdin.take()?, child.stdout.take()?);
            Some(Reader {
                child,
                stdin,
                stdout: BufReader::new(stdout),
            })
        })
    }

    /// Have the blocks read. Nothing if the Python has gone away.
    fn read(&mut self, blocks: &[&str]) -> Option<serde_json::Value> {
        let request = serde_json::json!({ "blocks": blocks }).to_string();
        writeln!(self.stdin, "{request}").ok()?;
        self.stdin.flush().ok()?;
        let mut answer = String::new();
        let read = self.stdout.read_line(&mut answer).ok()?;
        if read == 0 {
            return None;
        }
        serde_json::from_str(&answer).ok()
    }
}

/// What the checker's thread keeps between one look and the next.
#[derive(Default)]
struct Tools {
    python: Option<Reader>,
    /// There is no Python to be had; there is no use looking again.
    no_python: bool,
    no_node: bool,
    /// What node said of JavaScript it has seen already.
    javascript: HashMap<String, Option<(usize, usize, String)>>,
}

impl Tools {
    fn examine(&mut self, request: &Request) -> (Vec<Problem>, Names) {
        let lines: Vec<&str> = request.text.lines().collect();
        let mut problems = structure(&lines);
        let mut names = Names::default();
        let blocks = run::blocks(&lines);
        // A place in a block, as a place in the note.
        let within = |block: &run::Block, line: usize, columns: Range<usize>| {
            let line = (block.open + 1 + line).min(block.close.saturating_sub(1));
            let length = lines.get(line).map_or(0, |text| text.chars().count());
            // On a character of the line, so that it is somewhere a cursor
            // can be: what is wrong at the end of a line is marked on the
            // last thing on it.
            let start = columns.start.min(length.saturating_sub(1));
            (
                line,
                start..columns.end.clamp(start + 1, length.max(start + 1)),
            )
        };

        let python: Vec<&run::Block> = blocks
            .iter()
            .filter(|block| run::is_python(&block.language))
            .collect();
        if !python.is_empty()
            && let Some(answer) = self.read_python(&python, request)
        {
            for found in answer["problems"].as_array().into_iter().flatten() {
                let number = |at: usize| found[at].as_u64().unwrap_or(0) as usize;
                let Some(block) = python.get(number(0)) else {
                    continue;
                };
                let (line, columns) = within(block, number(1), number(2)..number(3));
                problems.push(Problem {
                    line,
                    columns,
                    message: found[4].as_str().unwrap_or("").to_owned(),
                    warning: found[5].as_bool().unwrap_or(false),
                });
            }
            let text = |value: &serde_json::Value| value.as_str().unwrap_or("").to_owned();
            names.defined = (answer["names"].as_array().into_iter().flatten())
                .map(|pair| (text(&pair[0]), text(&pair[1])))
                .collect();
            for (name, inside) in answer["members"].as_object().into_iter().flatten() {
                let inside = inside.as_array().into_iter().flatten().map(text).collect();
                names.members.insert(name.clone(), inside);
            }
        }

        for block in blocks
            .iter()
            .filter(|block| matches!(block.language.as_str(), "javascript" | "js" | "node"))
        {
            if let Some((line, column, message)) = self.check_javascript(&block.code) {
                let (line, columns) = within(block, line, column..column + 1);
                problems.push(Problem {
                    line,
                    columns,
                    message,
                    warning: false,
                });
            }
        }
        problems.sort_by_key(|problem| (problem.line, problem.columns.start));
        (problems, names)
    }

    fn read_python(
        &mut self,
        blocks: &[&run::Block],
        request: &Request,
    ) -> Option<serde_json::Value> {
        if self.no_python {
            return None;
        }
        let code: Vec<&str> = blocks.iter().map(|block| block.code.as_str()).collect();
        // One that has died is started again, once.
        for _ in 0..2 {
            if self.python.is_none() {
                self.python = Reader::start(&request.python, &request.folder);
            }
            let Some(reader) = self.python.as_mut() else {
                self.no_python = true;
                return None;
            };
            match reader.read(&code) {
                Some(answer) => return Some(answer),
                None => self.python = None,
            }
        }
        None
    }

    /// What node makes of some JavaScript: where it stops being able to
    /// read it (line and column, from nothing) and why, if it does.
    fn check_javascript(&mut self, code: &str) -> Option<(usize, usize, String)> {
        if let Some(known) = self.javascript.get(code) {
            return known.clone();
        }
        if self.no_node {
            return None;
        }
        let folder = run::scratch().ok()?;
        let file = folder.join("block.js");
        let said = std::fs::write(&file, code).ok().and_then(|()| {
            run::quiet("node")
                .arg("--check")
                .arg(&file)
                .stdin(Stdio::null())
                .output()
                .map_err(|_| self.no_node = true)
                .ok()
        });
        let _ = std::fs::remove_dir_all(&folder);
        let said = said?;
        let found = if said.status.success() {
            None
        } else {
            javascript_error(&String::from_utf8_lossy(&said.stderr))
        };
        if self.javascript.len() > 200 {
            self.javascript.clear();
        }
        self.javascript.insert(code.to_owned(), found.clone());
        found
    }
}

/// Read what `node --check` says of a file it cannot parse:
///
/// ```text
/// C:\tmp\block.js:3
/// let x = (1 + ;
///              ^
///
/// SyntaxError: Unexpected token ';'
/// ```
fn javascript_error(said: &str) -> Option<(usize, usize, String)> {
    let mut lines = said.lines();
    let line: usize = lines.next()?.rsplit(':').next()?.trim().parse().ok()?;
    let column = lines
        .clone()
        .take(3)
        .find(|line| line.trim_start().starts_with('^'))
        .map_or(0, |mark| mark.chars().take_while(|c| *c != '^').count());
    let message = lines
        .find(|line| line.contains("Error:"))
        .map_or("this is not JavaScript", |line| {
            line.split_once(": ").map_or(line, |(_, why)| why)
        });
    Some((line.saturating_sub(1), column, message.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_left_open_is_a_problem() {
        let fine = ["# Title", "```python", "x = 1", "```", "$$", "x", "$$"];
        assert!(structure(&fine).is_empty());

        let open = ["text", "```python", "x = 1", "", "more"];
        let found = structure(&open);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].line, found[0].columns.clone()), (1, 0..9));
        assert!(found[0].message.contains("code") && !found[0].warning);

        let math = ["---", "tags: [a]", "---", "$$", "x + y"];
        let found = structure(&math);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].line, 3);
        assert!(found[0].message.contains("math"));
    }

    #[test]
    fn what_node_says_is_read() {
        let said = "C:\\tmp\\folio-run-1\\block.js:3\nlet x = (1 + ;\n             ^\n\nSyntaxError: Unexpected token ';'\n    at wrapSafe (node:internal)\n\nNode.js v22.0.0\n";
        assert_eq!(
            javascript_error(said),
            Some((2, 13, "Unexpected token ';'".to_owned()))
        );
        assert_eq!(javascript_error(""), None);
        assert_eq!(javascript_error("something else entirely"), None);
    }
}
