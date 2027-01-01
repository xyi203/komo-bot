"""测试用的 ACP agent：提示词每行一个动作，照着做。参数：--load 只会 session/load，--login 要登录。"""
import json, os, subprocess, sys

log = open("agent.log", "a")
store = "agent-sessions.json"
asked = 0


def send(message):
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", **message}) + "\n")
    sys.stdout.flush()


def receive():
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    message = json.loads(line)
    log.write(line)
    log.flush()
    return message


def update(session, body):
    send({"method": "session/update", "params": {"sessionId": session, "update": body}})


def say(session, text):
    update(session, {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}})


def permitted(session, call):
    global asked
    asked += 1
    call = {"toolCallId": f"call-{asked}", "status": "pending", **call}
    update(session, {"sessionUpdate": "tool_call", **call})
    options = [
        {"optionId": "forever", "name": "Always", "kind": "allow_always"},
        {"optionId": "yes", "name": "Allow", "kind": "allow_once"},
        {"optionId": "no", "name": "Deny", "kind": "reject_once"},
    ]
    send({"id": f"ask-{asked}", "method": "session/request_permission",
          "params": {"sessionId": session, "toolCall": call, "options": options}})
    while True:
        message = receive()
        if message.get("id") == f"ask-{asked}":
            return message["result"]["outcome"].get("optionId") == "yes"


def turn(session, prompt, sessions):
    for line in prompt.splitlines():
        verb, _, rest = line.partition(" ")
        if verb == "say":
            say(session, rest)
        elif verb == "run":
            if not permitted(session, {"kind": "execute", "title": rest, "rawInput": {"CommandLine": rest}}):
                return "cancelled"
            subprocess.run(rest, shell=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        elif verb in ("edit", "delete"):
            if not permitted(session, {"kind": verb, "title": line, "locations": [{"path": rest}]}):
                return "cancelled"
            open(rest, "w").write("changed") if verb == "edit" else os.remove(rest)
        elif verb == "mystery":
            if not permitted(session, {"title": rest}):
                return "cancelled"
        elif verb == "recall":
            say(session, " / ".join(sessions[session][:-1]))
        elif verb == "crash":
            sys.stderr.write("boom\n")
            sys.stderr.flush()
            os._exit(3)
        elif verb == "hang":
            child = subprocess.Popen(["sleep", "300"])
            open("child.pid", "w").write(str(child.pid))
            while receive().get("method") != "session/cancel":
                pass
            return "cancelled"
    return "end_turn"


print("starting up, this line is not JSON", flush=True)
while True:
    message = receive()
    method, params = message.get("method"), message.get("params", {})
    sessions = json.load(open(store)) if os.path.exists(store) else {}
    session = params.get("sessionId")
    if method == "initialize":
        can = {"loadSession": True}
        if "--load" not in sys.argv:
            can["sessionCapabilities"] = {"resume": {}}
        result = {"protocolVersion": 1, "agentCapabilities": can}
    elif method == "session/new":
        if "--login" in sys.argv:
            send({"id": message["id"], "error": {"code": -32000, "message": "Authentication required"}})
            continue
        session = f"s{len(sessions) + 1}"
        sessions[session] = []
        result = {"sessionId": session}
    elif method in ("session/resume", "session/load"):
        if session not in sessions:
            send({"id": message["id"], "error": {"code": -32602, "message": "no such session"}})
            continue
        if method == "session/load":
            say(session, "replayed")
        result = {}
    elif method == "session/prompt":
        prompt = params["prompt"][0]["text"]
        sessions[session].append(prompt.splitlines()[0])
        json.dump(sessions, open(store, "w"))
        result = {"stopReason": turn(session, prompt, sessions)}
    else:
        continue
    json.dump(sessions, open(store, "w"))
    send({"id": message["id"], "result": result})
