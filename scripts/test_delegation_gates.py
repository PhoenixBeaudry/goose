"""Check dependency dispatch in goose run using a scripted, loopback-only model."""

import argparse
import contextlib
import json
import os
import sqlite3
import subprocess
import tempfile
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


def workers(db):
    with contextlib.closing(sqlite3.connect(db)) as conn:
        rows = conn.execute(
            "SELECT id, extension_data FROM sessions WHERE session_type='sub_agent' ORDER BY rowid"
        )
        # The session and its task metadata are written in separate transactions.
        return [
            (sid, task)
            for sid, data in rows
            if (task := json.loads(data or "{}").get("agent_task.v1"))
        ]


def call(name, **args):
    return {
        "tool_calls": [
            {
                "index": 0,
                "type": "function",
                "id": uuid.uuid4().hex,
                "function": {"name": name, "arguments": json.dumps(args)},
            }
        ]
    }


class Model(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b'{"data":[]}')

    def generate(self, body):
        fixture = self.server
        tools = {t["function"]["name"]: t["function"] for t in body.get("tools", [])}
        if "final_output" in tools:
            worker = (
                "Release"
                if any("RELEASE_WORKER" in str(m) for m in body["messages"])
                else "Gate"
            )
            # Give the coordinator time to enqueue Release before returning Gate's report.
            # This distinguishes scheduler enforcement from a model choosing not to delegate.
            if worker == "Gate":
                for _ in range(400):
                    if len(workers(fixture.db)) == 2:
                        fixture.queued = True
                        break
                    time.sleep(0.01)
                fixture.responded = True
                result = fixture.gate
            else:
                fixture.release_calls += 1
                if not fixture.responded:
                    fixture.early = True
                fixture.saw_result = "EVIDENCE123" in str(body["messages"])
                result = "succeeded"
            fields = {"summary": "EVIDENCE123 " + result}
            if "outcome" in tools["final_output"]["parameters"]["properties"]:
                fixture.structured = True
                fields.update(outcome=result)
            return call("final_output", **fields)
        if "delegate" in tools:
            children = workers(fixture.db)
            if not children:
                return call(
                    "delegate",
                    title="Gate",
                    role="reviewer",
                    instructions="GATE_WORKER",
                    background=True,
                )
            if len(children) == 1:
                return call(
                    "delegate",
                    title="Release",
                    role="reviewer",
                    instructions="RELEASE_WORKER",
                    background=True,
                    depends_on=[children[0][0]],
                )
            if any(
                w["status"] in ("queued", "running", "blocked") and not w.get("outcome")
                for _, w in children
            ):
                return call("team", action="wait")
        return {"content": "done"}

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        msg = self.generate(body)
        msg["role"] = "assistant"
        stop = "tool_calls" if "tool_calls" in msg else "stop"
        stream = body.get("stream")
        self.send_response(200)
        self.send_header(
            "Content-Type", "text/event-stream" if stream else "application/json"
        )
        self.end_headers()
        result = {
            "id": uuid.uuid4().hex,
            "model": body["model"],
            "object": "chat.completion.chunk" if stream else "chat.completion",
            "choices": [
                {
                    "index": 0,
                    "delta" if stream else "message": msg,
                    "finish_reason": stop,
                }
            ],
            "usage": {"total_tokens": 13, "prompt_tokens": 10, "completion_tokens": 3},
        }
        payload = json.dumps(result)
        self.wfile.write(
            (
                "data: " + payload + "\n\ndata: [DONE]\n\n" if stream else payload
            ).encode()
        )


def run(goose, gate):
    with tempfile.TemporaryDirectory(prefix="goose-gate-test-") as td:
        root = Path(td).resolve()
        with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
            server.db = root / "data/sessions/sessions.db"
            server.gate = gate
            server.structured = False
            server.queued = server.early = server.saw_result = server.responded = False
            server.release_calls = 0
            target = threading.Thread(
                target=server.serve_forever, args=(0.01,), daemon=True
            )
            target.start()
            (root / "config").mkdir()
            extensions = {
                name: {
                    "type": "platform",
                    "name": name,
                    "enabled": name == "summon",
                    "bundled": True,
                }
                for name in (
                    "summon",
                    "analyze",
                    "apps",
                    "scheduler",
                    "extensionmanager",
                    "developer",
                )
            }
            (root / "config/config.yaml").write_text(
                json.dumps(
                    {
                        "GOOSE_MODEL": "gpt-4o",
                        "GOOSE_PROVIDER": "openai",
                        "GOOSE_MODE": "auto",
                        "extensions": extensions,
                    }
                )
            )
            env = {
                "HOME": td,
                "GOOSE_PATH_ROOT": str(root),
                "PATH": os.defpath,
                "GOOSE_DISABLE_TELEMETRY": "1",
                "GOOSE_DISABLE_KEYRING": "1",
                "GOOSE_MODEL": "gpt-4o",
                "GOOSE_PROVIDER": "openai",
                "OPENAI_API_KEY": "mock",
                "OPENAI_HOST": "http://127.0.0.1:" + str(server.server_port),
                "OPENAI_BASE_PATH": "chat/completions",
            }
            try:
                process = subprocess.run(
                    [
                        goose,
                        "run",
                        "--name",
                        "Gate",
                        "--text",
                        "Check a dependency.",
                        "--max-turns",
                        "8",
                        "--quiet",
                    ],
                    env=env,
                    check=False,
                    cwd=root,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    text=True,
                    timeout=20,
                )
            finally:
                server.shutdown()
                target.join()
            results = workers(server.db)
            states = [[w["title"], w["status"], w.get("outcome")] for _, w in results]
            if process.returncode != 0:
                raise RuntimeError(f"CLI failed with status {process.returncode}")
            valid = (
                len(results) == 2
                and server.queued
                and not server.early
                and results[1][1]["depends_on"] == [results[0][0]]
                and (not server.structured or results[0][1].get("outcome") == gate)
                and server.release_calls == int(gate == "succeeded")
                and server.saw_result == (gate == "succeeded")
            )
            record = {
                "gate": gate,
                "states": states,
                "release_calls": server.release_calls,
                "queued": server.queued,
                "early": server.early,
                "context": server.saw_result,
                "passed": valid,
            }
            print(json.dumps(record), flush=True)
            return valid


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--goose", type=Path, required=True)
    args = parser.parse_args()
    outcomes = ["succeeded", "blocked", "partial", "failed"]
    # Evaluate every case even when comparing a build with known failures.
    results = [run(args.goose.resolve(), gate) for gate in outcomes]
    raise SystemExit(0 if all(results) else 1)
