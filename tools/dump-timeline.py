#!/usr/bin/env python3
"""Dump the mogrix knowledge DB to a chronological timeline.

Produces two artifacts:
  - <out>.md     human-readable timeline grouped by date
  - <out>.jsonl  one event per line, content-hashed for cross-machine merge

Run on each machine (Mac + builder box) with a distinct --source label.
A separate merge step (Phase 2) will dedupe by content_hash and unify.

No third-party deps — stdlib only — so it runs anywhere with Python 3.8+.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import socket
import sqlite3
import sys
from collections import defaultdict
from pathlib import Path
from typing import Iterable


# Per-table extraction. Each returns iterable of event dicts with a common shape:
#   date     — ISO timestamp string (from DB, assumed UTC)
#   table    — source table name
#   id       — row id within that table (NOT stable across machines)
#   kind     — sub-type for grouping (e.g. DECISION, FINDING, NEGATIVE)
#   title    — short headline
#   body     — longer narrative text (may be empty)
#   meta     — dict of structured fields (tags, project, file_path, etc.)


def extract_knowledge(conn: sqlite3.Connection) -> Iterable[dict]:
    rows = conn.execute(
        "SELECT id, created_at, topic, kind, summary, detail, tags, project, "
        "rationale, alternatives FROM knowledge ORDER BY created_at, id"
    )
    for r in rows:
        yield {
            "date": r["created_at"],
            "table": "knowledge",
            "id": r["id"],
            "kind": (r["kind"] or "finding").upper(),
            "title": f"{r['topic']}: {r['summary']}" if r["topic"] else r["summary"],
            "body": r["detail"] or "",
            "meta": {
                "tags": r["tags"],
                "project": r["project"],
                "rationale": r["rationale"],
                "alternatives": r["alternatives"],
            },
        }


def extract_errors(conn: sqlite3.Connection) -> Iterable[dict]:
    rows = conn.execute(
        "SELECT id, created_at, pattern, context, root_cause, fix, tags, project "
        "FROM errors ORDER BY created_at, id"
    )
    for r in rows:
        body_parts = []
        if r["context"]:
            body_parts.append(f"**Context:** {r['context']}")
        if r["root_cause"]:
            body_parts.append(f"**Root cause:** {r['root_cause']}")
        if r["fix"]:
            body_parts.append(f"**Fix:** {r['fix']}")
        yield {
            "date": r["created_at"],
            "table": "errors",
            "id": r["id"],
            "kind": "ERROR",
            "title": r["pattern"],
            "body": "\n\n".join(body_parts),
            "meta": {"tags": r["tags"], "project": r["project"]},
        }


def extract_negatives(conn: sqlite3.Connection) -> Iterable[dict]:
    rows = conn.execute(
        "SELECT id, created_at, category, what_failed, why_failed, "
        "correct_approach, severity, project FROM negative_knowledge "
        "ORDER BY created_at, id"
    )
    for r in rows:
        body_parts = []
        if r["why_failed"]:
            body_parts.append(f"**Why it failed:** {r['why_failed']}")
        if r["correct_approach"]:
            body_parts.append(f"**Correct approach:** {r['correct_approach']}")
        yield {
            "date": r["created_at"],
            "table": "negative_knowledge",
            "id": r["id"],
            "kind": "NEGATIVE",
            "title": f"{r['category']}: {r['what_failed']}",
            "body": "\n\n".join(body_parts),
            "meta": {"severity": r["severity"], "project": r["project"]},
        }


def extract_rules(conn: sqlite3.Connection) -> Iterable[dict]:
    rows = conn.execute(
        "SELECT id, created_at, title, keywords, file_path, description, category "
        "FROM rules ORDER BY created_at, id"
    )
    for r in rows:
        yield {
            "date": r["created_at"],
            "table": "rules",
            "id": r["id"],
            "kind": "RULE",
            "title": r["title"],
            "body": r["description"] or "",
            "meta": {
                "keywords": r["keywords"],
                "file_path": r["file_path"],
                "category": r["category"],
            },
        }


def extract_snapshots(conn: sqlite3.Connection) -> Iterable[dict]:
    rows = conn.execute(
        "SELECT id, created_at, session_id, sequence_num, goal, progress, "
        "open_questions, blockers, next_steps, active_files, key_decisions "
        "FROM snapshots ORDER BY created_at, id"
    )
    for r in rows:
        body_parts = []
        for label, key in [
            ("Goal", "goal"),
            ("Progress", "progress"),
            ("Open questions", "open_questions"),
            ("Blockers", "blockers"),
            ("Next steps", "next_steps"),
            ("Key decisions", "key_decisions"),
        ]:
            if r[key]:
                body_parts.append(f"**{label}:** {r[key]}")
        yield {
            "date": r["created_at"],
            "table": "snapshots",
            "id": r["id"],
            "kind": "SNAPSHOT",
            "title": f"Snapshot #{r['sequence_num']} (session {r['session_id']})",
            "body": "\n\n".join(body_parts),
            "meta": {"active_files": r["active_files"]},
        }


def extract_sessions(conn: sqlite3.Connection) -> Iterable[dict]:
    rows = conn.execute(
        "SELECT id, created_at, status, current_task, findings_summary, "
        "next_steps, blockers FROM sessions ORDER BY created_at, id"
    )
    for r in rows:
        body_parts = []
        for label, key in [
            ("Current task", "current_task"),
            ("Findings", "findings_summary"),
            ("Next steps", "next_steps"),
            ("Blockers", "blockers"),
        ]:
            if r[key]:
                body_parts.append(f"**{label}:** {r[key]}")
        yield {
            "date": r["created_at"],
            "table": "sessions",
            "id": r["id"],
            "kind": "SESSION",
            "title": f"Session {r['id']} ({r['status']})",
            "body": "\n\n".join(body_parts),
            "meta": {},
        }


def extract_tasks(conn: sqlite3.Connection) -> Iterable[dict]:
    rows = conn.execute(
        "SELECT id, created, updated, subject, status, description, blockers, project "
        "FROM tasks ORDER BY created, id"
    )
    for r in rows:
        body_parts = []
        if r["description"]:
            body_parts.append(r["description"])
        if r["blockers"]:
            body_parts.append(f"**Blockers:** {r['blockers']}")
        if r["updated"] and r["updated"] != r["created"]:
            body_parts.append(f"_Last updated: {r['updated']}_")
        yield {
            "date": r["created"],
            "table": "tasks",
            "id": r["id"],
            "kind": f"TASK/{r['status'].upper()}",
            "title": r["subject"],
            "body": "\n\n".join(body_parts),
            "meta": {"status": r["status"], "project": r["project"]},
        }


EXTRACTORS = [
    extract_knowledge,
    extract_errors,
    extract_negatives,
    extract_rules,
    extract_snapshots,
    extract_sessions,
    extract_tasks,
]


def content_hash(event: dict) -> str:
    """Stable hash over content fields only — survives cross-machine dedupe.

    Excludes `id` (autoincrement, per-DB) and `source`. Includes table so two
    different tables can't collide on identical text.
    """
    payload = "\n".join([
        event["table"],
        (event.get("title") or "").strip(),
        (event.get("body") or "").strip(),
    ])
    return hashlib.sha1(payload.encode("utf-8")).hexdigest()[:16]


# Ordering inside a single date — sets the narrative reading order.
KIND_ORDER = {
    "SESSION": 0,
    "SNAPSHOT": 1,
    "DECISION": 2,
    "FINDING": 3,
    "ERROR": 4,
    "NEGATIVE": 5,
    "RULE": 6,
}


def kind_sort_key(kind: str) -> int:
    base = kind.split("/", 1)[0]
    return KIND_ORDER.get(base, 99)


def write_jsonl(events: list[dict], path: Path, source: str) -> None:
    with path.open("w", encoding="utf-8") as f:
        for ev in events:
            out = dict(ev)
            out["source"] = source
            out["content_hash"] = content_hash(ev)
            f.write(json.dumps(out, ensure_ascii=False) + "\n")


def write_markdown(events: list[dict], path: Path, source: str) -> None:
    by_date: dict[str, list[dict]] = defaultdict(list)
    for ev in events:
        day = (ev["date"] or "")[:10] or "unknown"
        by_date[day].append(ev)

    lines: list[str] = []
    lines.append(f"# Mogrix timeline — {source}")
    lines.append("")
    lines.append(f"Source DB: `{source}`. Events: {len(events)}. "
                 f"Range: {min(by_date)} → {max(by_date)}.")
    lines.append("")
    lines.append("All timestamps UTC. Within a day, ordered: "
                 "SESSION → SNAPSHOT → DECISION → FINDING → ERROR → NEGATIVE → RULE → TASK.")
    lines.append("")

    for day in sorted(by_date):
        lines.append(f"## {day}")
        lines.append("")
        day_events = sorted(
            by_date[day],
            key=lambda e: (kind_sort_key(e["kind"]), e["date"], e["table"], e["id"]),
        )
        for ev in day_events:
            time_part = (ev["date"] or "")[11:19]
            lines.append(f"### [{ev['kind']}] {ev['title']}")
            lines.append("")
            lines.append(f"_{time_part} · {ev['table']}#{ev['id']} · hash `{content_hash(ev)}`_")
            lines.append("")
            if ev["body"]:
                lines.append(ev["body"])
                lines.append("")
            meta_clean = {k: v for k, v in ev["meta"].items() if v}
            if meta_clean:
                meta_str = " · ".join(f"**{k}:** {v}" for k, v in meta_clean.items())
                lines.append(meta_str)
                lines.append("")

    path.write_text("\n".join(lines), encoding="utf-8")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--db", default=".claude/knowledge.db",
                        help="Path to knowledge.db (default: .claude/knowledge.db)")
    parser.add_argument("--source", default=None,
                        help="Label for this machine (default: hostname)")
    parser.add_argument("--out", default="timeline",
                        help="Output basename — writes <out>.md and <out>.jsonl")
    parser.add_argument("--format", choices=["md", "jsonl", "both"], default="both")
    args = parser.parse_args()

    db_path = Path(args.db)
    if not db_path.exists():
        print(f"ERROR: DB not found at {db_path}", file=sys.stderr)
        return 1

    source = args.source or socket.gethostname().split(".")[0]
    out_base = Path(args.out)

    conn = sqlite3.connect(str(db_path))
    conn.row_factory = sqlite3.Row

    events: list[dict] = []
    for extractor in EXTRACTORS:
        try:
            events.extend(extractor(conn))
        except sqlite3.OperationalError as e:
            print(f"WARN: {extractor.__name__} failed: {e}", file=sys.stderr)

    events.sort(key=lambda e: (e["date"] or "", e["table"], e["id"]))

    print(f"Extracted {len(events)} events from {db_path} (source={source})")
    by_table: dict[str, int] = defaultdict(int)
    for ev in events:
        by_table[ev["table"]] += 1
    for tbl, n in sorted(by_table.items()):
        print(f"  {tbl}: {n}")

    if args.format in ("md", "both"):
        md_path = out_base.with_suffix(".md")
        write_markdown(events, md_path, source)
        print(f"Wrote {md_path}")
    if args.format in ("jsonl", "both"):
        jsonl_path = out_base.with_suffix(".jsonl")
        write_jsonl(events, jsonl_path, source)
        print(f"Wrote {jsonl_path}")

    return 0


if __name__ == "__main__":
    sys.exit(main())
