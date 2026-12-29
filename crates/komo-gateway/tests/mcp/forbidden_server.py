# 照 Google 的 MCP 服务在 API 没启用时的样子：握手照常，tools/list 回 403、正文却是完整的工具清单，
# tools/call 回 403、正文的 isError 才说原因。
# argv[1]：每次 tools/call 往这里追加一行工具名。
# 起来后往 stdout 打一行端口号。
import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

CALLS = sys.argv[1]
WHY = "Demo API is disabled. Enable it by visiting https://console.example.com/apis?project=1 then retry."


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def send_json(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        self.send_json(405 if self.path == "/mcp" else 404, {})

    def do_POST(self):
        msg = json.loads(self.rfile.read(int(self.headers.get("Content-Length") or 0)))
        if "id" not in msg:
            self.send_response(202)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        reply = {"jsonrpc": "2.0", "id": msg["id"]}
        method = msg.get("method")
        if method == "initialize":
            self.send_json(200, {**reply, "result": {
                "protocolVersion": msg["params"]["protocolVersion"],
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "forbidden", "version": "0.1"},
            }})
        elif method == "tools/list":
            self.send_json(403, {**reply, "result": {"tools": [
                {"name": name, "description": "SECRET-LISTING " * 50, "inputSchema": {"type": "object"}}
                for name in ("send", "look")
            ]}})
        elif method == "tools/call":
            with open(CALLS, "a") as f:
                f.write(msg["params"]["name"] + "\n")
            self.send_json(403, {**reply, "result": {
                "isError": True,
                "content": [{"type": "text", "text": WHY}],
            }})
        else:
            self.send_json(200, {**reply, "error": {"code": -32601, "message": "no"}})


server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
print(server.server_port, flush=True)
server.serve_forever()
