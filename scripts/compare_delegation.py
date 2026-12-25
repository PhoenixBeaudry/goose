#!/usr/bin/env python3
"""Compare matched trials produced by benchmark_delegation.py."""

import argparse
import json
import statistics
from pathlib import Path


def load(path):
    rows = {}
    for line in path.read_text().splitlines():
        row = json.loads(line)
        key = (row["case"], row["trial"])
        if key in rows:
            raise ValueError(f"Duplicate case and trial in {path}: {key}")
        rows[key] = row
    if not rows or len({r["binary"] for r in rows.values()}) != 1:
        raise ValueError(f"Expected runs of exactly one binary in {path}")
    return rows


def summarize(rows):
    def total(name):
        return sum(r.get(name, 0) for r in rows)

    gated = [r for r in rows if r.get("dependent_queued")]
    withheld = sum(r["checks"]["withheld"] for r in gated)
    tokens = [r.get("tokens") for r in rows]
    return {
        "passed": f"{total('passed')}/{len(rows)}",
        "exits": sum(r["exit"] != 0 for r in rows),
        "median_s": round(statistics.median(r["seconds"] for r in rows), 2),
        "total_tokens": sum(tokens) if None not in tokens else "missing",
        "workers": total("workers"),
        "rereads": total("repeated_reads"),
        "questions": total("questions"),
        "false_success": total("unsupported_success"),
        "withheld_if_queued": f"{withheld}/{len(gated)}" if gated else "—",
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    args = parser.parse_args()
    old, new = load(args.baseline), load(args.candidate)
    if old.keys() != new.keys():
        parser.error("Match the case names and trial numbers in both inputs.")
    if (
        len(
            {
                (row["provider"], row["model"])
                for runs in (old, new)
                for row in runs.values()
            }
        )
        != 1
    ):
        parser.error("All trials must use the same model and provider.")
    print("case", "build", *summarize(list(old.values())), sep="\t")
    for case in sorted({c for c, _ in old}) + ["all"]:
        for name, runs in [("baseline", old), ("candidate", new)]:
            selected = [r for (c, _), r in runs.items() if c == case or case == "all"]
            print(case, name, *summarize(selected).values(), sep="\t")


if __name__ == "__main__":
    main()
