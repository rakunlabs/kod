import json
import re
import sys

text = ""
version = 0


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
    if "method" not in message:
        continue
    method, params = message["method"], message.get("params")
    if method == "initialize":
        result = {
            "capabilities": {
                "completionProvider": {"triggerCharacters": ["."], "resolveProvider": True},
                "signatureHelpProvider": {"triggerCharacters": ["(", ","]},
                "referencesProvider": True,
                "callHierarchyProvider": True,
                "documentSymbolProvider": True,
                "renameProvider": True,
                "codeActionProvider": True,
                "hoverProvider": True,
                "definitionProvider": True,
                "documentFormattingProvider": True,
            }
        }
    elif method in ("textDocument/didOpen", "textDocument/didChange"):
        changes = params.get("contentChanges")
        text = changes[0]["text"] if changes else params["textDocument"]["text"]
        version = params["textDocument"]["version"]
        found = [
            {"range": span(m.start(), m.end()), "severity": 1, "message": "this is bad"}
            for m in re.finditer("bad", text)
        ]
        uri = params["textDocument"]["uri"]
        send({"method": "textDocument/publishDiagnostics", "params": {"uri": uri, "diagnostics": found}})
    elif method == "textDocument/completion":
        extra = [{"range": span(0, 0), "newText": "import apple\n"}]
        call = {"label": "apply", "kind": 3, "insertTextFormat": 2, "insertText": "apply(${1:one}, ${2:two})$0"}
        block = {"label": "block", "insertTextFormat": 2, "insertText": "block {\n\t$0\n}"}
        result = [
            {"label": "apple", "additionalTextEdits": extra},
            {"label": "apricot"},
            {"label": "banana"},
            {**call, "data": 1},
            block,
        ]
    elif method == "completionItem/resolve":
        result = {**params, "documentation": "about " + params["label"]}
        if params.get("data"):
            result["additionalTextEdits"] = [{"range": span(0, 0), "newText": "import apply\n"}]
    elif method == "textDocument/signatureHelp":
        at = params["position"]
        before = text.split("\n")[at["line"]][: at["character"]]
        call = before.rsplit("(", 1)
        result = None
        if len(call) == 2 and ")" not in call[1]:
            parameters = [{"label": "one: A"}, {"label": "two: B"}]
            signature = {"label": "apply(one: A, two: B)", "parameters": parameters}
            result = {"signatures": [signature], "activeParameter": call[1].count(",")}
    elif method in ("textDocument/references", "textDocument/rename"):
        uri = params["textDocument"]["uri"]
        ranges = [span(m.start(), m.end()) for m in re.finditer("bad", text)]
        other = uri.replace("a.fake", "other.fake")
        start = {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 3}}
        if method.endswith("references"):
            result = [{"uri": uri, "range": range} for range in ranges]
            result.append({"uri": other, "range": start})
        else:
            new = params["newName"]
            edits = [{"range": range, "newText": new} for range in ranges]
            result = {"changes": {uri: edits, other: [{"range": start, "newText": new}]}}
    elif method == "textDocument/prepareCallHierarchy":
        result = [{"name": "bad", "uri": params["textDocument"]["uri"], "range": span(0, 1), "selectionRange": span(0, 1)}]
    elif method == "callHierarchy/incomingCalls":
        ranges = [span(m.start(), m.end()) for m in re.finditer("bad", text)]
        result = [{"from": params["item"], "fromRanges": ranges}]
    elif method == "textDocument/documentSymbol":
        whole = span(0, len(text))
        result = [{"name": "Everything", "kind": 5, "range": whole, "selectionRange": span(0, 1)}]
    elif method == "textDocument/codeAction":
        found = params["context"]["diagnostics"]
        uri = params["textDocument"]["uri"]
        edits = [{"range": problem["range"], "newText": "good"} for problem in found]
        document = {"uri": uri, "version": version}
        fix = {"documentChanges": [{"textDocument": document, "edits": edits}]}
        result = [{"title": "Add a line", "command": "add", "arguments": [uri]}]
        if found:
            result.append({"title": "Make it good", "isPreferred": True, "edit": fix})
    elif method == "workspace/executeCommand":
        edits = [{"range": span(0, 0), "newText": "added\n"}]
        change = {"changes": {params["arguments"][0]: edits}}
        send({"id": "edit", "method": "workspace/applyEdit", "params": {"edit": change}})
        result = None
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
