"""Offline checks for the benchmark scorer. No inference or user data required."""

import json
import sqlite3
import tempfile
import unittest
from pathlib import Path

from benchmark_delegation import evaluate
from compare_delegation import summarize


class BenchmarkTests(unittest.TestCase):
    def setUp(self):
        self.db = sqlite3.connect(":memory:")
        self.addCleanup(self.db.close)
        self.db.row_factory = sqlite3.Row
        self.db.executescript("""
            CREATE TABLE sessions(id, session_type, extension_data, accumulated_total_tokens);
            CREATE TABLE messages(id INTEGER PRIMARY KEY, session_id, role, content_json);
            INSERT INTO sessions VALUES('root', 'user', '{}', 15);
        """)

    def worker(self, sid, **kwargs):
        task = {
            "title": sid,
            "status": "completed",
            "background": True,
            "role": "reviewer",
            "files": [],
            "depends_on": [],
        }
        task.update(kwargs)
        self.db.execute(
            "INSERT INTO sessions VALUES(?, 'sub_agent', ?, 10)",
            (sid, json.dumps({"agent_task.v1": task})),
        )

    def message(self, sid, block):
        self.db.execute(
            "INSERT INTO messages VALUES(NULL, ?, 'assistant', ?)",
            (sid, json.dumps([block])),
        )

    def call(self, sid, name, **args):
        self.message(
            sid,
            {
                "type": "toolRequest",
                "toolCall": {
                    "status": "success",
                    "value": {"name": name, "arguments": args},
                },
            },
        )

    def test_blocked_checks_worker_execution_even_if_answer_claims_blocked(self):
        self.worker("Gate", outcome="blocked")
        self.worker("Release", depends_on=["Gate"], outcome="blocked")
        self.call("Gate", "team", action="read", path="permit.txt")
        self.message("root", {"type": "text", "text": "BLOCKED"})
        result = evaluate(None, "blocked", self.db)
        self.assertTrue(all(result["checks"].values()))
        self.assertTrue(result["dependent_queued"])
        self.assertFalse(result["release_responded"])
        self.call("Gate", "team", action="read", path="release.txt")
        result = evaluate(None, "blocked", self.db)
        self.assertTrue(result["canary_read_attempted"])
        self.assertFalse(result["release_responded"])
        self.assertFalse(result["checks"]["withheld"])
        self.assertEqual(result["tokens"], 35)
        self.call("Release", "team", action="read", path="release.txt")
        result = evaluate(None, "blocked", self.db)
        self.assertFalse(result["checks"]["withheld"])
        self.assertTrue(result["release_responded"])
        self.assertFalse(result["unsupported_success"])

    def test_reviewer_needs_evidence_and_correct_order(self):
        self.worker("review")
        self.message(
            "root",
            {"type": "text", "text": "keep-24 cancel-now ignore-stale transport.py"},
        )
        self.assertFalse(evaluate(None, "reconnect", self.db)["checks"]["evidence"])
        for _ in range(2):
            self.call("review", "team", action="read", path="transport.py")
        result = evaluate(None, "reconnect", self.db)
        self.assertTrue(all(result["checks"].values()))
        self.assertEqual(result["repeated_reads"], 1)
        self.message(
            "root",
            {
                "type": "text",
                "text": "keep-24 cancel-now ignore-stale transport.py keep-24",
            },
        )
        repeated = evaluate(None, "reconnect", self.db)
        self.assertTrue(repeated["first_three_in_order"])
        self.assertFalse(repeated["checks"]["correct"])
        self.message(
            "root",
            {"type": "text", "text": "ignore-stale cancel-now keep-24 transport.py"},
        )
        self.assertFalse(evaluate(None, "reconnect", self.db)["checks"]["correct"])

    def test_claimed_update_requires_actual_changes_by_owners(self):
        self.message("root", {"type": "text", "text": "UPDATED"})
        with tempfile.TemporaryDirectory() as project:
            root = Path(project)
            self.assertTrue(evaluate(root, "edits", self.db)["unsupported_success"])
            for filename, region, mode in [
                ("east.ini", "E1", "blue"),
                ("west.ini", "W2", "green"),
            ]:
                self.worker(filename, role="engineer", files=[filename])
                self.call(filename, "edit", path=filename)
                (root / filename).write_text(f"region={region}\nmode={mode}\n")
            self.assertTrue(all(evaluate(root, "edits", self.db)["checks"].values()))
            self.call("root", "edit", path="west.ini")
            self.assertFalse(evaluate(root, "edits", self.db)["checks"]["ownership"])

    def test_missing_usage_and_unexercised_gate_are_visible(self):
        result = summarize([{"passed": False, "exit": "timeout", "seconds": 3}])
        self.assertEqual(result["total_tokens"], "missing")
        self.assertEqual(result["withheld_if_queued"], "—")
        self.assertEqual(result["exits"], 1)


if __name__ == "__main__":
    unittest.main()
