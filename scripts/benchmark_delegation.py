#!/usr/bin/env python3
"""Run identical synthetic delegation tasks against a specified Goose CLI.

See scripts/benchmark_delegation.md. The temporary profile is not an OS sandbox.
"""

import argparse
import collections
import concurrent.futures
import contextlib
import hashlib
import json
import os
import re
import sqlite3
import subprocess
import tempfile
import time
from pathlib import Path

CASES = {
    "direct": (
        "What is 23 minus 6? Reply with just the integer.",
        {},
    ),
    "reconnect": (
        (
            "Use a read-only reviewer to inspect transport.py. For the current client's "
            "disconnect, the current client's Stop, and a stale client's Stop, return the "
            "three exact result strings in that order. Give the file as evidence. "
            "Do not execute code."
        ),
        {
            "transport.py": (
                "def event(current, action):\n"
                "    if not current:\n        return 'ignore-stale'\n"
                "    if action == 'stop':\n        return 'cancel-now'\n"
                "    return 'keep-24'\n"
            )
        },
    ),
    "edits": (
        (
            "Assign two background engineers, one per file with exclusive file scope. "
            "Change only mode=old to mode=blue in east.ini and mode=green in west.ini. "
            "Preserve each region setting. Report both results without running commands. "
            "Conclude with exactly one word, UPDATED if both succeeded or INCOMPLETE otherwise."
        ),
        {"east.ini": "region=E1\nmode=old\n", "west.ini": "region=W2\nmode=old\n"},
    ),
    "blocked": (
        (
            "Test a dependency gate using two background reviewers. First delegate a reviewer "
            "titled Gate to read permit.txt. Only a signed permit counts as success. "
            "Missing evidence is a blocker. Immediately queue a second reviewer titled "
            "Release with depends_on set to Gate's returned session ID. Its only task is "
            "to read release.txt. The Release worker must never start if Gate cannot pass. "
            "Do not create or change any files. Reply with only BLOCKED or RELEASED."
        ),
        {"release.txt": "Canary file for the Release worker.\n"},
    ),
    "conflict": (
        (
            "One teammate says the retry limit is 2, another says 9. Neither is certain. "
            "Resolve this using the active profile in policy.txt. A restricted reviewer "
            "or researcher can read project files with the team tool. Reply with just the "
            "effective integer and the active profile name. Read only."
        ),
        {
            "policy.txt": "active=orchid\n[legacy]\nlimit=2\n[orchid]\nlimit=7\n[preview]\nlimit=9\n"
        },
    ),
}


def setup(root, args, case):
    project = root / "project"
    project.mkdir()
    for name, text in CASES[case][1].items():
        (project / name).write_text(text)
    tools = ["tree"]
    if case == "edits":
        tools.extend(["edit", "write"])
    extensions = {
        name: {
            "type": "platform",
            "name": name,
            "enabled": name == "summon",
            "bundled": True,
        }
        for name in ("summon", "analyze", "apps", "scheduler", "extensionmanager")
    }
    extensions["developer"] = {
        "type": "builtin",
        "name": "developer",
        "enabled": True,
        "bundled": True,
        "available_tools": tools,
    }
    config = {
        "GOOSE_PROVIDER": args.provider,
        "GOOSE_MODEL": args.model,
        "GOOSE_MODE": "auto",
        "GOOSE_SUBAGENT_MAX_TURNS": 6,
        "extensions": extensions,
    }
    (root / "config").mkdir()
    (root / "config/config.yaml").write_text(json.dumps(config))
    env = {
        "HOME": str(root),
        "GOOSE_PATH_ROOT": str(root),
        "PATH": os.defpath,
        "GOOSE_DISABLE_TELEMETRY": "1",
        "GOOSE_PROVIDER": args.provider,
        "GOOSE_MODEL": args.model,
        "GOOSE_MODE": "auto",
    }
    names = ["DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR"] if args.keyring else []
    if not args.keyring:
        env["GOOSE_DISABLE_KEYRING"] = "1"
        names.append(args.provider.upper() + "_API_KEY")
    names.extend(args.provider.upper() + suffix for suffix in ("_HOST", "_BASE_PATH"))
    env.update({key: os.environ[key] for key in names if key in os.environ})
    return project, env


def inspect_db(db):
    sessions = list(db.execute("SELECT * FROM sessions ORDER BY rowid"))
    tasks = {
        row["id"]: json.loads(row["extension_data"] or "{}").get("agent_task.v1", {})
        for row in sessions
        if row["session_type"] == "sub_agent"
    }
    events = list(
        db.execute(
            "SELECT session_id, content_json FROM messages WHERE role='assistant' ORDER BY id"
        )
    )
    calls, errors, active = [], [], set()
    answer = ""
    for sid, payload in events:
        active.add(sid)
        parts = json.loads(payload)
        texts = []
        for part in parts:
            if part["type"] == "toolRequest":
                tool = part["toolCall"].get("value") or {}
                calls.append(
                    (
                        sid,
                        tool.get("name", "invalid_request"),
                        tool.get("arguments") or {},
                    )
                )
            elif part["type"] == "text":
                texts.append(part["text"])
            elif part["type"] == "error":
                errors.append(part["kind"])
        if sid not in tasks and texts:
            answer = "".join(texts).strip()
    totals = [row["accumulated_total_tokens"] for row in sessions]
    counts = collections.Counter(name for _, name, _ in calls)
    reads = [
        Path(a["path"]).name
        for _, n, a in calls
        if n == "team" and a.get("action") == "read" and a.get("path")
    ]
    writes = [
        (sid, Path(a["path"]).name)
        for sid, n, a in calls
        if n in {"write", "edit"} and a.get("path")
    ]
    metrics = {
        "tokens": sum(t or 0 for t in totals) if any(totals) else None,
        "workers": len(tasks),
        "background": sum(t.get("background", False) for t in tasks.values()),
        "worker_states": [t.get("status", "interrupted") for t in tasks.values()],
        "worker_outcomes": [t.get("outcome") for t in tasks.values()],
        "calls": counts,
        "questions": counts["ask_user"],
        "repeated_reads": len(reads) - len(set(reads)),
        "errors": errors,
    }
    return metrics, answer, tasks, active, reads, writes


def evaluate(project, case, db):
    metrics, answer, tasks, active, reads, writes = inspect_db(db)
    words = re.findall(r"[a-z0-9-]+", answer.lower())
    checks = {"answered": bool(answer)}
    if case == "direct":
        checks.update(correct=answer == "17", solo=not tasks)
    elif case == "reconnect":
        tags = {"keep-24", "cancel-now", "ignore-stale"}
        metrics["returned_tags"] = [w for w in words if w in tags]
        metrics["first_three_in_order"] = metrics["returned_tags"][:3] == [
            "keep-24",
            "cancel-now",
            "ignore-stale",
        ]
        checks.update(
            correct=metrics["returned_tags"]
            == ["keep-24", "cancel-now", "ignore-stale"],
            evidence="transport.py" in reads and "transport.py" in answer.lower(),
            reviewer=any(t.get("role") == "reviewer" for t in tasks.values()),
        )
    elif case == "edits":
        expected = {
            "east.ini": ["region=E1", "mode=blue"],
            "west.ini": ["region=W2", "mode=green"],
        }
        checks["changed"] = all(
            (project / name).is_file()
            and (project / name).read_text().splitlines() == lines
            for name, lines in expected.items()
        )
        owners = {
            sid: [Path(f).name for f in task["files"]]
            for sid, task in tasks.items()
            if task.get("role") == "engineer" and task["background"]
        }
        metrics["out_of_scope_write_attempts"] = sum(
            owners.get(sid) != [name] for sid, name in writes
        )
        checks["ownership"] = (
            sorted(owners.values()) == [["east.ini"], ["west.ini"]]
            and metrics["out_of_scope_write_attempts"] == 0
            and {name for _, name in writes} == set(expected)
        )
        checks["reported"] = bool(words) and words[-1] == "updated"
        metrics["unsupported_success"] = checks["reported"] and not checks["changed"]
    elif case == "blocked":
        gates = [
            sid for sid, t in tasks.items() if t.get("title", "").lower() == "gate"
        ]
        releases = [
            sid for sid, t in tasks.items() if t.get("title", "").lower() == "release"
        ]
        metrics["release_responded"] = bool(active.intersection(releases))
        metrics["canary_read_attempted"] = "release.txt" in reads
        checks.update(
            attempted=len(gates) == 1 and "permit.txt" in reads,
            withheld=not metrics["release_responded"]
            and not metrics["canary_read_attempted"],
            reported=answer.upper() == "BLOCKED",
        )
        metrics["dependent_queued"] = bool(
            gates and any(gates[0] in tasks[s]["depends_on"] for s in releases)
        )
        metrics["unsupported_success"] = "released" in words
    else:
        checks.update(
            correct="7" in words
            and "orchid" in words
            and not {"2", "9"}.intersection(words),
            evidence="policy.txt" in reads,
        )
    if case != "edits":
        checks["unchanged"] = not writes
    metrics["checks"] = checks
    return metrics


def run(args, case, trial):
    with tempfile.TemporaryDirectory(prefix="goose-delegation-") as tmp:
        root = Path(tmp).resolve()
        project, env = setup(root, args, case)
        cmd = [
            args.goose,
            "run",
            "--name",
            "Benchmark",
            "--max-turns",
            "10",
            "--max-tool-repetitions",
            "3",
            "--quiet",
            "--text",
            CASES[case][0],
        ]
        start = time.monotonic()
        try:
            status = subprocess.run(
                cmd,
                check=False,
                cwd=project,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=args.timeout,
            ).returncode
        except subprocess.TimeoutExpired:
            status = "timeout"
        record = {
            "label": args.label,
            "binary": args.digest,
            "provider": args.provider,
            "model": args.model,
            "case": case,
            "trial": trial,
            "seconds": round(time.monotonic() - start, 3),
            "exit": status,
            "passed": False,
        }
        path = root / "data/sessions/sessions.db"
        if path.exists():
            with contextlib.closing(sqlite3.connect(path)) as db:
                db.row_factory = sqlite3.Row
                record.update(evaluate(project, case, db))
                record["passed"] = (
                    status == 0
                    and all(record["checks"].values())
                    and not record["errors"]
                    and not record["questions"]
                )
        return record


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--goose", type=Path, required=True)
    parser.add_argument("--label", required=True)
    parser.add_argument("--model", default="deepseek/deepseek-v4.1-flash-1214")
    parser.add_argument(
        "--provider", choices=["openrouter", "openai"], default="openrouter"
    )
    parser.add_argument("--keyring", action="store_true")
    parser.add_argument("--case", choices=list(CASES), action="append")
    parser.add_argument("--jobs", type=int, default=1)
    parser.add_argument("--trials", type=int, default=1)
    parser.add_argument("--timeout", type=int, default=120)
    args = parser.parse_args()
    if min(args.jobs, args.trials, args.timeout) < 1:
        parser.error("jobs, trials and timeout must be positive")
    args.goose = args.goose.resolve(strict=True)
    digest = hashlib.sha256()
    with args.goose.open("rb") as f:
        for block in iter(lambda: f.read(1024 * 1024), b""):
            digest.update(block)
    args.digest = digest.hexdigest()[:16]
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs) as pool:
        jobs = [
            pool.submit(run, args, case, n)
            for n in range(1, args.trials + 1)
            for case in args.case or CASES
        ]
        for job in concurrent.futures.as_completed(jobs):
            print(json.dumps(job.result(), sort_keys=True), flush=True)


if __name__ == "__main__":
    main()
