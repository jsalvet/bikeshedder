#!/usr/bin/env python3
"""A stand-in for gopls: finds `func <word>` and every use of <word> in the .go files of its
workspace folders. Like real servers, it refuses to answer before `initialized`, and crashes
on some code (asked about `Crash`). A module with a file `broken` makes it complain."""
import json, os, re, signal, sys, time
from urllib.parse import unquote, quote

if sys.argv[1:] == ["version"]:
    print("fake")
    sys.exit()


def read():
    size = None
    while (line := sys.stdin.buffer.readline()).strip():
        name, value = line.decode().split(":")
        size = int(value) if name == "Content-Length" else size
    return json.loads(sys.stdin.buffer.read(size)) if size else sys.exit()


def write(message):
    body = json.dumps({"jsonrpc": "2.0", **message}).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()


def path(uri):
    path = unquote(uri.removeprefix("file://"))
    return path.removeprefix("/") if os.name == "nt" else path


def uri(path):
    return "file:///" + quote(path.replace("\\", "/"), safe="/:") if os.name == "nt" else "file://" + quote(path)


def places(pattern):
    for folder in folders:
        for top, _, names in os.walk(folder):
            for file in sorted(os.path.join(top, n) for n in names if n.endswith(".go")):
                for row, line in enumerate(open(file, encoding="utf-8")):
                    for m in re.finditer(pattern, line):
                        at = {"line": row, "character": m.start(1)}
                        yield m[1], {"uri": uri(file), "range": {"start": at, "end": at}}


folders, initialized = [], False
while True:
    m = read()
    method, params, answer = m.get("method"), m.get("params"), None
    if method == "initialize":
        folders = [path(f["uri"]) for f in params["workspaceFolders"]]
        time.sleep(0.1)
        write({"id": m["id"], "result": {"capabilities": {}}})
        continue
    if method == "initialized":
        initialized = True
        if any(os.path.exists(os.path.join(f, "broken")) for f in folders):
            write({"method": "window/showMessage", "params": {"type": 1, "message": "go.mod is broken\nmore"}})
        for kind in ("begin", "end"):
            write({"method": "$/progress", "params": {"token": 1, "value": {"kind": kind, "title": "Setting up workspace"}}})
        continue
    if "id" not in m or not method:
        continue
    if not initialized:
        write({"id": m["id"], "error": {"code": -32002, "message": "not initialized"}})
        continue
    if method == "workspace/symbol":
        answer = [{"name": n, "kind": 12, "location": l} for n, l in places(r"func (\w*%s\w*)" % re.escape(params["query"]))]
    else:
        at = params["position"]
        line = open(path(params["textDocument"]["uri"]), encoding="utf-8").read().split("\n")[at["line"]]
        word = next(w[0] for w in re.finditer(r"\w+", line) if w.start() <= at["character"] <= w.end())
        if word == "Crash":
            # 0xC0000005, an access violation, is how a crash ends on Windows.
            os._exit(-0x3FFFFFFB) if os.name == "nt" else os.kill(os.getpid(), signal.SIGKILL)
        answer = [l for _, l in places((r"func (%s)\b" if method.endswith("definition") else r"\b(%s)\b") % word)]
    write({"id": m["id"], "result": answer})
