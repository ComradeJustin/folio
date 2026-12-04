"""A stand-in agent for tests: it speaks the Agent Client Protocol on its
standard input and output, and does a few fixed things when told to.

    anything   says it back, with the notes it was told of
    edit       asks leave, then reads, rewrites and reads again the note
               `note.md` through the client, and tries to write outside
    slow       thinks until it is told to stop
    spawn      starts another program, which outlives the answer, and says
               which it is
    which      says which model and effort are chosen
    markdown   answers in Markdown
    remember   says what it was told earlier in the session
    later      waits a moment, then adds a line to `note.md` without asking
    elsewhere  after a while, adds a line to `other.md` and makes `made.md`,
               without asking

It keeps what it was told in each session in the folder it works in, and
takes a session up again when asked to (`session/load`), saying it over as
the protocol has it. Given `forgetful`, it says it cannot do that.

Given `held`, it does not say it is there until the file `.folio/let-go` is
in the folder it was started in, so that it can be seen starting.
"""
import json
import os
import queue
import subprocess
import sys
import threading
import time
import uuid

# What can be chosen about a session, and what is. Given `older`, it is said
# the way the protocol had it before: the models apart, and nothing else.
OLDER = "older" in sys.argv[1:]
FORGETFUL = "forgetful" in sys.argv[1:]
HELD = "held" in sys.argv[1:]
MODELS = [("small", "Small"), ("big", "Big")]
EFFORTS = [("low", "Low"), ("high", "High")]
chosen = {"model": "small", "effort": "low"}


def options():
    def option(ident, name, category, values):
        offered = [{"value": value, "name": named, "description": named + " it is"} for value, named in values]
        return {
            "id": ident,
            "name": name,
            "category": category,
            "type": "select",
            "currentValue": chosen[ident],
            "options": offered,
        }

    return [option("model", "Model", "model", MODELS), option("effort", "Effort", "thought_level", EFFORTS)]


out_lock = threading.Lock()
answers = {}
stop = threading.Event()
cwd = None
asked = 0


def send(message):
    with out_lock:
        sys.stdout.write(json.dumps(message) + "\n")
        sys.stdout.flush()


def ask(method, params):
    """Ask the client for something, and wait for what it says."""
    global asked
    asked += 1
    # Ids that are text, not numbers: a client has to cope with both.
    ident = "ask-%d" % asked
    box = queue.Queue()
    answers[ident] = box
    send({"jsonrpc": "2.0", "id": ident, "method": method, "params": params})
    return box.get(timeout=30)


def update(session, body):
    params = {"sessionId": session, "update": body}
    send({"jsonrpc": "2.0", "method": "session/update", "params": params})


def say(session, text):
    content = {"type": "text", "text": text}
    update(session, {"sessionUpdate": "agent_message_chunk", "content": content})


def kept(session):
    """The file what was said in a session is kept in."""
    return os.path.join(cwd, ".folio", "stand-in", session + ".json")


def heard(session):
    """What was said to it in a session so far."""
    try:
        with open(kept(session), encoding="utf-8") as file:
            return json.load(file)
    except (OSError, ValueError):
        return []


def opened():
    """What a session says of itself when it is opened, or taken up again."""
    result = {}
    if OLDER:
        result["models"] = {
            "currentModelId": chosen["model"],
            "availableModels": [{"modelId": value, "name": name} for value, name in MODELS],
        }
    else:
        result["configOptions"] = options()
    return result


def turn(ident, params):
    session = params["sessionId"]
    blocks = params["prompt"]
    text = " ".join(b.get("text", "") for b in blocks if b["type"] == "text")
    links = [b["name"] for b in blocks if b["type"] == "resource_link"]
    reason = "end_turn"
    earlier = heard(session)
    os.makedirs(os.path.dirname(kept(session)), exist_ok=True)
    with open(kept(session), "w", encoding="utf-8") as file:
        json.dump(earlier + [text], file)
    if text == "remember":
        say(session, "I was told: " + "; ".join(earlier) if earlier else "I was told nothing")
    elif text == "edit":
        path = os.path.join(cwd, "note.md")
        plan = [{"content": "Rewrite the note", "priority": "high", "status": "in_progress"}]
        update(session, {"sessionUpdate": "plan", "entries": plan})
        call = {
            "sessionUpdate": "tool_call",
            "toolCallId": "t1",
            "title": "Edit note.md",
            "kind": "edit",
            "status": "pending",
            "locations": [{"path": path}],
        }
        update(session, call)
        options = [
            {"optionId": "yes", "name": "Allow", "kind": "allow_once"},
            {"optionId": "no", "name": "Reject", "kind": "reject_once"},
        ]
        leave = ask(
            "session/request_permission",
            {"sessionId": session, "toolCall": {"toolCallId": "t1", "title": "Edit note.md"}, "options": options},
        )
        outcome = leave.get("result", {}).get("outcome", {})
        if outcome.get("optionId") != "yes":
            update(session, {"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "failed"})
            say(session, "Not allowed: " + outcome.get("outcome", "?"))
        else:
            before = ask("fs/read_text_file", {"sessionId": session, "path": path})["result"]["content"]
            wrote = ask(
                "fs/write_text_file",
                {"sessionId": session, "path": path, "content": before + "Added by the agent.\n"},
            )
            first = ask("fs/read_text_file", {"sessionId": session, "path": path, "line": 1, "limit": 1})
            outside = os.path.join(os.path.dirname(cwd), "outside-the-vault.txt")
            beyond = ask("fs/write_text_file", {"sessionId": session, "path": outside, "content": "x"})
            update(session, {"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed"})
            say(session, "Wrote it" if "result" in wrote else "Could not write it")
            say(session, "; first line: " + first["result"]["content"].strip())
            say(session, "; outside: " + ("refused" if "error" in beyond else "written"))
    elif text == "later":
        time.sleep(0.5)
        path = os.path.join(cwd, "note.md")
        was = ask("fs/read_text_file", {"sessionId": session, "path": path})["result"]["content"]
        ask("fs/write_text_file", {"sessionId": session, "path": path, "content": was + "Added later.\n"})
        say(session, "Wrote it later")
    elif text == "elsewhere":
        # (After a while: what is changed in the second a window opens in
        # is taken to have been there when it opened.)
        time.sleep(1.5)
        other = os.path.join(cwd, "other.md")
        was = ask("fs/read_text_file", {"sessionId": session, "path": other})["result"]["content"]
        ask("fs/write_text_file", {"sessionId": session, "path": other, "content": was + "Added elsewhere.\n"})
        made = os.path.join(cwd, "made.md")
        ask("fs/write_text_file", {"sessionId": session, "path": made, "content": "# Made\n"})
        say(session, "Changed other.md and made made.md")
    elif text == "spawn":
        idle = [sys.executable, "-c", "import time; time.sleep(120)"]
        other = subprocess.Popen(idle, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
        say(session, "started %d" % other.pid)
    elif text == "slow":
        thought = {"type": "text", "text": "Thinking slowly"}
        update(session, {"sessionUpdate": "agent_thought_chunk", "content": thought})
        reason = "cancelled" if stop.wait(30) else "end_turn"
        stop.clear()
    elif text == "which":
        say(session, "model %s, effort %s" % (chosen["model"], chosen["effort"]))
    elif text == "markdown":
        say(session, "## What I found\n\nSome **bold** words, some `code`, and a list:\n\n")
        say(session, "- one\n- two\n\n```python\nprint(\"hello\")  # said\n```\n\n")
        say(session, "| item | cost |\n|:--|--:|\n| tea | 2 |\n| coffee | 30 |\n\n")
        say(session, "With $e^{i\\pi} = -1$ in a line, and on its own:\n\n$$\n\\int_0^1 x^2 \\, dx = \\frac{1}{3}\n$$\n\n---\nThe end.\n")
    else:
        say(session, "You said: " + text)
        say(session, " (about " + ", ".join(links) + ")")
    send({"jsonrpc": "2.0", "id": ident, "result": {"stopReason": reason}})


for line in sys.stdin:
    message = json.loads(line)
    method = message.get("method")
    if method == "initialize":
        while HELD and not os.path.exists(".folio/let-go"):
            time.sleep(0.01)
        info = {"name": "fake", "title": "Fake Agent", "version": "1"}
        can = {"loadSession": not FORGETFUL}
        result = {"protocolVersion": 1, "agentCapabilities": can, "agentInfo": info, "authMethods": []}
        send({"jsonrpc": "2.0", "id": message["id"], "result": result})
    elif method == "session/new":
        cwd = message["params"]["cwd"]
        servers = [server["name"] for server in message["params"]["mcpServers"]]
        sys.stderr.write("tools from: %s\n" % ", ".join(servers))
        sys.stderr.flush()
        result = opened()
        result["sessionId"] = "session-" + uuid.uuid4().hex[:8]
        send({"jsonrpc": "2.0", "id": message["id"], "result": result})
    elif method == "session/load":
        cwd = message["params"]["cwd"]
        session = message["params"]["sessionId"]
        if FORGETFUL or not os.path.exists(kept(session)):
            error = {"code": -32002, "message": "Resource not found", "data": "no such session"}
            send({"jsonrpc": "2.0", "id": message["id"], "error": error})
        else:
            # The session is said over from its start, and then it is open.
            for text in heard(session):
                content = {"type": "text", "text": text}
                update(session, {"sessionUpdate": "user_message_chunk", "content": content})
                say(session, "(said over) " + text)
            send({"jsonrpc": "2.0", "id": message["id"], "result": opened()})
    elif method == "session/set_config_option" and not OLDER:
        params = message["params"]
        known = dict(MODELS if params["configId"] == "model" else EFFORTS)
        if params["configId"] in chosen and params["value"] in known:
            chosen[params["configId"]] = params["value"]
            send({"jsonrpc": "2.0", "id": message["id"], "result": {"configOptions": options()}})
        else:
            error = {"code": -32602, "message": "Invalid params", "data": "no such choice"}
            send({"jsonrpc": "2.0", "id": message["id"], "error": error})
    elif method == "session/set_model" and OLDER:
        chosen["model"] = message["params"]["modelId"]
        send({"jsonrpc": "2.0", "id": message["id"], "result": {}})
    elif method == "session/prompt":
        threading.Thread(target=turn, args=(message["id"], message["params"]), daemon=True).start()
    elif method == "session/cancel":
        stop.set()
    elif method is None and message.get("id") in answers:
        answers.pop(message["id"]).put(message)
