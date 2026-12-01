#!/usr/bin/env python3
"""Exercise a real Pica window and three synthetic MCP CLI processes.

Usage: xvfb-run -a python3 scripts/check-live-review.py TARGET_PROFILE_DIRECTORY
The directory must contain the pica-desktop and pica executables from one build.
"""
import hashlib
import json
import os
from pathlib import Path
import secrets
import selectors
import subprocess
import sys
import tempfile
import time

if len(sys.argv) != 2:
    raise SystemExit("usage: check-live-review.py TARGET_PROFILE_DIRECTORY")
target = Path(sys.argv[1]).resolve(strict=True)
desktop = target / "pica-desktop"
cli = target / "pica"

with tempfile.TemporaryDirectory(prefix="pica-review-native-") as directory:
    root = Path(directory).resolve()
    workspace = root / "工作区 🙂"
    workspace.mkdir()
    note = workspace / "测试 🙂.md"
    note.write_bytes("甲文🙂\r\n".encode())
    config = root / "config"
    ipc = root / "ipc"
    config.mkdir(mode=0o700)
    ipc.mkdir(mode=0o700)
    env = dict(os.environ, PICA_CONFIG_DIR=str(config), PICA_DATA_DIR=str(root/"data"), PICA_IPC_DIR=str(ipc))
    env.pop("PICA_MCP_CREDENTIAL", None)
    contents = '[mcp]\nenabled = true\nwrite_mode = "review_required"\nallow_agent_review = true\n'
    tokens = {}
    principals = {}
    for client, role in [("author", "author"), ("reviewer1", "reviewer"), ("reviewer2", "reviewer")]:
        principal = secrets.token_hex(16)
        credential_id = secrets.token_hex(16)
        token = f"{credential_id}.{secrets.token_hex(32)}"
        digest = hashlib.sha256(b"pica:live-mcp-credential:v1\0" + token.encode()).hexdigest()
        principals[client] = principal
        tokens[client] = token
        contents += f'\n[[mcp.credentials]]\nprincipal = "{principal}"\nrole = "{role}"\ncredential_id = "{credential_id}"\ndigest = "{digest}"\n'
    (config / "settings.toml").write_text(contents)
    app = subprocess.Popen([desktop, workspace], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    clients = []

    class Client:
        def __init__(self, token):
            self.next_id = 1
            self.process = subprocess.Popen(
                [cli, "mcp", "--live", "--workspace", workspace],
                env=dict(env, PICA_MCP_CREDENTIAL=token),
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                text=True, encoding="utf-8",
            )
            clients.append(self.process)

        def send(self, method, params):
            request = {"jsonrpc":"2.0", "id":self.next_id, "method":method, "params":params}
            self.next_id += 1
            self.process.stdin.write(json.dumps(request) + "\n")
            self.process.stdin.flush()

        def receive(self):
            with selectors.DefaultSelector() as selector:
                selector.register(self.process.stdout, selectors.EVENT_READ)
                if not selector.select(10):
                    raise TimeoutError("no Live MCP response")
            line = self.process.stdout.readline()
            if not line:
                raise RuntimeError("Live MCP client disconnected")
            return json.loads(line)["result"]

        def call(self, method, **params):
            self.send(method, params)
            return self.receive()

        def tool(self, name, **arguments):
            return self.call("tools/call", name=name, arguments=arguments)["structuredContent"]

    try:
        for _ in range(120):
            if (ipc / "desktop.sock").exists():
                break
            if app.poll() is not None:
                raise RuntimeError("desktop quit during startup")
            time.sleep(.1)
        else:
            raise TimeoutError("desktop socket did not appear")
        time.sleep(.8)
        a = Client(tokens["author"])
        b = Client(tokens["reviewer1"])
        c = Client(tokens["reviewer2"])
        for client, expected in [(a, "author"), (b, "reviewer"), (c, "reviewer")]:
            init = client.call("initialize", protocolVersion="2025-06-18", clientInfo={"name":"same-name"})
            assert init["capabilities"]["experimental"]["picaReview"]["role"] == expected
        assert "proposal_accept" not in {tool["name"] for tool in a.call("tools/list")["tools"]}
        assert "proposal_accept" in {tool["name"] for tool in b.call("tools/list")["tools"]}
        assert "doc_apply_edits" not in {tool["name"] for tool in b.call("tools/list")["tools"]}
        assert b.tool("doc_create", path="blocked.md", content="test")["code"] == "WRITE_FORBIDDEN"
        assert not (workspace / "blocked.md").exists()
        path = note.name
        base = a.tool("doc_read", path=path)["revision"]
        proposal = a.tool("doc_apply_edits", path=path, expected_revision=base,
                         edits=[{"range":{"start":0,"end":3},"replacement":"乙"}])
        assert proposal["status"] == "pending_review"
        assert note.read_bytes() == "甲文🙂\r\n".encode()
        proposal_id = proposal["proposal_id"]
        page = b.tool("proposal_read", proposal_id=proposal_id)
        assert page["hunks"][0]["before"] == "甲" and page["hunks"][0]["after"] == "乙"
        assert page["plan_hash"] == c.tool("proposal_read", proposal_id=proposal_id)["plan_hash"]
        args = {"proposal_id":proposal_id, "expected_plan_hash":page["plan_hash"],
                "expected_base_revisions":page["base_revisions"]}
        assert a.tool("proposal_accept", **args)["code"] == "REVIEWER_REQUIRED"
        b.send("tools/call", {"name":"proposal_accept", "arguments":args})
        c.send("tools/call", {"name":"proposal_accept", "arguments":args})
        receipts = [client.receive()["structuredContent"] for client in (b, c)]
        receipt = next(r for r in receipts if r.get("state") == "accepted")
        duplicate = next(r for r in receipts if r.get("code") == "ALREADY_RESOLVED")
        assert receipt == duplicate["proposal"]
        assert receipt == a.tool("proposal_get", proposal_id=proposal_id)
        assert receipt["author_principal"] == principals["author"]
        assert receipt["resolved_by"]["principal"] in {principals["reviewer1"], principals["reviewer2"]}
        assert receipt["outcome"]["saved"]
        assert note.read_bytes() == "乙文🙂\r\n".encode()
        print("Live desktop + three stdio processes: separate principals, two concurrent decisions, one saved revision")
    finally:
        for process in [*clients, app]:
            if process.poll() is None:
                process.terminate()
        for process in [*clients, app]:
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
