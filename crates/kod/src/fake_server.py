import json
import re
import sys

text = ""


def read():
    length = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            sys.exit(0)
        if line == b"\r\n":
            return json.loads(sys.stdin.buffer.read(length))
        if line.lower().startswith(b"content-length:"):
            length = int(line.split(b":")[1])


def send(message):
    body = json.dumps({"jsonrpc": "2.0", **message}).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n%s" % (len(body), body))
    sys.stdout.buffer.flush()


def place(at):
    before = text[:at]
    return {"line": before.count("\n"), "character": at - (before.rfind("\n") + 1)}


def span(start, end):
    return {"start": place(start), "end": place(end)}


while True:
    message = read()
    method, params = message["method"], message.get("params")
    if method == "initialize":
        result = {
            "capabilities": {
                "completionProvider": {"triggerCharacters": ["."]},
                "hoverProvider": True,
                "definitionProvider": True,
                "documentFormattingProvider": True,
            }
        }
    elif method in ("textDocument/didOpen", "textDocument/didChange"):
        changes = params.get("contentChanges")
        text = changes[0]["text"] if changes else params["textDocument"]["text"]
        found = [
            {"range": span(m.start(), m.end()), "severity": 1, "message": "this is bad"}
            for m in re.finditer("bad", text)
        ]
        uri = params["textDocument"]["uri"]
        send({"method": "textDocument/publishDiagnostics", "params": {"uri": uri, "diagnostics": found}})
    elif method == "textDocument/completion":
        extra = [{"range": span(0, 0), "newText": "import apple\n"}]
        result = [{"label": "apple", "additionalTextEdits": extra}, {"label": "apricot"}, {"label": "banana"}]
    elif method == "textDocument/hover":
        result = {"contents": {"kind": "markdown", "value": "**about** this"}}
    elif method == "textDocument/definition":
        at = text.index("target")
        result = {"uri": params["textDocument"]["uri"], "range": span(at, at + 6)}
    elif method == "textDocument/formatting":
        result = [{"range": span(0, len(text)), "newText": text.replace("  ", " ")}]
    elif method == "exit":
        sys.exit(0)
    else:
        result = None
    if "id" in message:
        send({"id": message["id"], "result": result})
