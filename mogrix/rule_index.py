"""Index mogrix rule files into the shared mcm-engine store over MCP.

Files stay authoritative. ``mogrix/rules/loader.py`` reads the YAML to drive
builds and never consults the knowledge store; nothing here feeds the build
path. What lands in the store is a *searchable summary*.

What goes in ``content``: structure and prose — the package name, which rule
keys are present, the names they carry (dropped BuildRequires, injected compat
functions, configure flags), and every YAML comment, which is where the real
reasoning lives (a skip rationale is worth more than the sed that implements
it). What deliberately does NOT go in: the embedded shell, sed replacements and
C bodies. Those are code, they are hard enough to maintain in one place, and a
second copy in a database would rot.

Markdown rules under ``rules/methods/`` are different: the file *is* prose, so
it is carried whole.

Idempotency: ``add_rule`` upserts on title (``find_rule_by_title`` ->
``_revise_rule``), so re-running this is safe and reports "unchanged" for rules
whose summary did not move. Titles therefore must stay stable — the YAML title
format ``"<pkg> package rules"`` matches what the retired in-process plugin
emitted, so the rows imported from the old SQLite store get revised in place
rather than duplicated.
"""

from __future__ import annotations

import json
import re
import subprocess
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any, Iterator

import yaml

DEFAULT_ENDPOINT = "http://192.168.8.88:8080/mcp"
DEFAULT_PROJECT = "mogrix"

# Keys whose values are executable bodies. Summarised by shape, never copied.
CODE_KEYS = {
    "prep_commands",
    "install_cleanup",
    "remove_lines",
    "comment_conditionals",
    "force_conditionals",
    "remove_conditionals",
    "rewrite_paths",
    "build_commands",
    "post_commands",
}

# Keys whose values are identifier lists — package names, symbols, flags.
# Safe and valuable to carry: this is what makes the index searchable.
NAME_LIST_KEYS = {
    "drop_buildrequires",
    "drop_requires",
    "drop_subpackages",
    "drop_provides",
    "explicit_provides",
    "add_requires",
    "inject_compat_functions",
    "configure_disable",
    "configure_flags",
    "meson_flags",
    "cmake_flags",
    "extra_cflags",
    "extra_ldflags",
    "files_no_lang",
}

# Keys that are dicts of NAME -> value; carry the names only.
DICT_NAME_KEYS = {"export_vars", "ac_cv_overrides"}

# Top-level keys carried verbatim (scalars, short lists, prose rationale).
TOP_VERBATIM = {
    "package",
    "skip",
    "skip_reason",
    "blocked",
    "blocked_reason",
    "skip_mrqs_rebase",
    "skip_manpages",
    "language",
    "aliases",
    "classes",
    "build_after",
    "add_source",
    "add_patch",
    "upstream",
}

MAX_NAMES = 40
MAX_VALUE_CHARS = 300


def _fmt_list(values: Any, limit: int = MAX_NAMES) -> str:
    if not isinstance(values, (list, tuple)):
        return _truncate(str(values))
    items = [str(v) for v in values]
    shown = items[:limit]
    out = ", ".join(shown)
    if len(items) > limit:
        out += f", … (+{len(items) - limit} more)"
    return _truncate(out, 600)


def _truncate(text: str, limit: int = MAX_VALUE_CHARS) -> str:
    text = " ".join(str(text).split())
    return text if len(text) <= limit else text[: limit - 1] + "…"


def comment_lines(raw: str) -> list[str]:
    """Every standalone ``#`` comment, in file order, de-duplicated.

    Inline trailing comments are skipped: they usually annotate a code body we
    are not carrying, so they read as orphaned fragments out of context.
    """
    out: list[str] = []
    seen: set[str] = set()
    for line in raw.splitlines():
        stripped = line.strip()
        if not stripped.startswith("#"):
            continue
        text = stripped.lstrip("#").strip()
        if not text or text in seen:
            continue
        seen.add(text)
        out.append(text)
    return out


# Spec macros (%configure, %{buildroot}) and spec directives (Patch131:,
# Source0:) are identifiers, not code: short, stable, and the thing you actually
# want to search for. Everything else in a pattern is command text and is
# dropped. A `spec_replacements` *pattern* is not an anchor in mogrix — it is
# frequently a verbatim excerpt of the shell being matched.
_MACRO_TOKEN = re.compile(r"%\{[A-Za-z0-9_?!:\-]+\}|%[A-Za-z_][A-Za-z0-9_]*")
_SPEC_DIRECTIVE = re.compile(r"\b((?:Patch|Source)\d*|BuildRequires|Requires|Provides):")


def _identifiers(text: str, limit: int = 10) -> list[str]:
    """Spec macros and directives mentioned in a pattern — never the pattern."""
    found = _MACRO_TOKEN.findall(text) + [
        m.group(1) + ":" for m in _SPEC_DIRECTIVE.finditer(text)
    ]
    return list(dict.fromkeys(found))[:limit]


def _summarize_code_key(key: str, value: Any) -> str:
    """Describe a code-bearing key by shape. Bodies are never copied."""
    if isinstance(value, (list, tuple)):
        n = len(value)
        macros: list[str] = []
        for item in value:
            if isinstance(item, dict):
                probe = " ".join(
                    str(item.get(f, "")) for f in ("pattern", "match", "from")
                )
            else:
                probe = str(item)
            macros.extend(_identifiers(probe))
        macros = list(dict.fromkeys(macros))[:12]
        base = f"{n} entr{'y' if n == 1 else 'ies'} (bodies not indexed)"
        if macros:
            base += f"; touches: {', '.join(macros)}"
        return base
    if isinstance(value, dict):
        return f"{len(value)} key(s): {_fmt_list(sorted(value), 12)}"
    return "present (body not indexed)"


def _looks_like_code(text: str) -> bool:
    return any(m in text for m in ("sed -i", "<<EOF", "$(", "&&", "||", "`"))


def _summarize_smoke(value: Any) -> str:
    """smoke_test is [{command, expect}] — carry the expectations, not commands."""
    if not isinstance(value, (list, tuple)):
        return "present"
    expects = [
        str(item.get("expect"))
        for item in value
        if isinstance(item, dict) and item.get("expect")
    ]
    base = f"{len(value)} test(s)"
    if expects:
        base += f"; expects: {_fmt_list(expects, 12)}"
    return base


def summarize_yaml(path: Path, rel_path: str) -> dict[str, str] | None:
    """Build title/keywords/category/content for one YAML rule file."""
    try:
        raw = path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError):
        return None
    try:
        data = yaml.safe_load(raw)
    except yaml.YAMLError:
        return None
    if not isinstance(data, dict):
        return None

    pkg = str(data.get("package") or path.stem)
    lines: list[str] = [f"Package: {pkg}", f"Source: {rel_path}", ""]

    notes = comment_lines(raw)
    if notes:
        lines.append("Notes (from file comments):")
        lines.extend(f"  {n}" for n in notes)
        lines.append("")

    # Top-level metadata.
    top: list[str] = []
    for key in sorted(data):
        if key in ("package", "rules"):
            continue
        value = data[key]
        if key == "smoke_test":
            top.append(f"  {key}: {_summarize_smoke(value)}")
        elif key in TOP_VERBATIM:
            if isinstance(value, (list, tuple)):
                top.append(f"  {key}: {_fmt_list(value)}")
            elif isinstance(value, dict):
                top.append(f"  {key}: {_fmt_list(sorted(value))}")
            else:
                top.append(f"  {key}: {_truncate(value)}")
        elif key in CODE_KEYS:
            top.append(f"  {key}: {_summarize_code_key(key, value)}")
        else:
            rendered = (
                _fmt_list(value)
                if isinstance(value, list)
                else _fmt_list(sorted(value))
                if isinstance(value, dict)
                else _truncate(value)
            )
            if _looks_like_code(rendered):
                rendered = _summarize_code_key(key, value)
            top.append(f"  {key}: {rendered}")
    if top:
        lines.append("Package metadata:")
        lines.extend(top)
        lines.append("")

    # The rules: block.
    rules = data.get("rules")
    keyword_names: list[str] = []
    if isinstance(rules, dict) and rules:
        lines.append("Rules:")
        for key in sorted(rules):
            value = rules[key]
            if key in CODE_KEYS:
                lines.append(f"  {key}: {_summarize_code_key(key, value)}")
            elif key in NAME_LIST_KEYS:
                rendered = _fmt_list(value)
                if _looks_like_code(rendered):
                    rendered = _summarize_code_key(key, value)
                lines.append(f"  {key}: {rendered}")
                if isinstance(value, (list, tuple)):
                    keyword_names.extend(str(v) for v in value[:MAX_NAMES])
            elif key in DICT_NAME_KEYS:
                names = sorted(value) if isinstance(value, dict) else []
                lines.append(f"  {key}: {_fmt_list(names)}")
                keyword_names.extend(names[:MAX_NAMES])
            elif key == "spec_replacements":
                lines.append(f"  {key}: {_summarize_code_key(key, value)}")
            else:
                rendered = (
                    _fmt_list(value)
                    if isinstance(value, (list, tuple))
                    else _fmt_list(sorted(value))
                    if isinstance(value, dict)
                    else _truncate(value)
                )
                if _looks_like_code(rendered):
                    rendered = _summarize_code_key(key, value)
                lines.append(f"  {key}: {rendered}")
        lines.append("")

    rule_keys = sorted(rules) if isinstance(rules, dict) else []
    kw = [pkg, "package rules", *rule_keys, *dict.fromkeys(keyword_names)]

    return {
        "title": f"{pkg} package rules",
        "keywords": ", ".join(dict.fromkeys(k for k in kw if k))[:1000],
        "category": "packages",
        "content": "\n".join(lines).strip(),
        "file_path": rel_path,
    }


def summarize_md(path: Path, rel_path: str) -> dict[str, str] | None:
    """Markdown method docs are prose — carried whole."""
    try:
        raw = path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError):
        return None

    title = ""
    for line in raw.splitlines():
        s = line.strip()
        if s.startswith("# ") and not s.startswith("## "):
            title = s[2:].strip()
            break
    if not title:
        title = path.stem.replace("-", " ").replace("_", " ")

    keywords = ""
    category = "methods"
    for line in raw.splitlines():
        s = line.strip()
        m = re.match(r"\*\*Keywords?:\*\*\s*(.+)", s, re.IGNORECASE)
        if m:
            keywords = m.group(1).strip()
            continue
        m = re.match(r"\*\*Category:\*\*\s*(.+)", s, re.IGNORECASE)
        if m:
            category = m.group(1).strip()

    if not keywords:
        keywords = ", ".join(
            dict.fromkeys(w for w in re.split(r"[^A-Za-z0-9_+-]+", title) if len(w) > 2)
        )

    return {
        "title": title,
        "keywords": keywords[:1000] or path.stem,
        "category": category,
        "content": raw.strip(),
        "file_path": rel_path,
    }


class MCMClient:
    """Minimal streamable-HTTP MCP client — just enough to call add_rule."""

    def __init__(self, endpoint: str = DEFAULT_ENDPOINT, timeout: int = 60):
        self.endpoint = endpoint
        self.timeout = timeout
        self.session_id: str | None = None

    def _post(self, body: dict, notify: bool = False) -> dict | None:
        headers = {
            "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream",
        }
        if self.session_id:
            headers["Mcp-Session-Id"] = self.session_id
        req = urllib.request.Request(
            self.endpoint, data=json.dumps(body).encode(), headers=headers
        )
        with urllib.request.urlopen(req, timeout=self.timeout) as resp:
            if not self.session_id:
                self.session_id = resp.headers.get("Mcp-Session-Id")
            raw = resp.read().decode()
        if notify:
            return None
        for line in raw.splitlines():
            line = line.strip()
            if line.startswith("data: "):
                line = line[6:]
            if line.startswith("{"):
                try:
                    return json.loads(line)
                except json.JSONDecodeError:
                    continue
        return None

    def connect(self) -> str:
        resp = self._post(
            {
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": {"name": "mogrix-sync-rules", "version": "1"},
                },
            }
        )
        self._post(
            {"jsonrpc": "2.0", "method": "notifications/initialized"}, notify=True
        )
        info = (resp or {}).get("result", {}).get("serverInfo", {})
        return f"{info.get('name', '?')} {info.get('version', '?')}"

    def add_rule_with_read(self, arguments: dict) -> str:
        """Read the rule we are about to write, then write it.

        This is read-before-write on its merits: the stored summary is what we
        are replacing, so consulting it first is correct. It also happens to be
        what the engine's 'rules_check' nudge asks for (its resolver set is
        check_compat / read_rule / report_error / search), which matters because
        a batch sync otherwise looks like an agent writing without ever reading.

        If the engine still refuses a write, that refusal is returned as-is and
        the caller reports it. Enforcement thresholds are the operator's to set,
        not this tool's to work around.
        """
        file_path = arguments.get("file_path") or ""
        if file_path:
            try:
                self.call_tool("read_rule", {"file_path": file_path})
            except Exception:
                pass  # advisory; the write reports for itself
        return self.call_tool("add_rule", arguments)

    def call_tool(self, name: str, arguments: dict) -> str:
        resp = self._post(
            {
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {"name": name, "arguments": arguments},
            }
        )
        if resp is None:
            return "(no response)"
        if "error" in resp:
            return f"ERROR: {resp['error'].get('message', resp['error'])}"
        content = resp.get("result", {}).get("content", [])
        return " ".join(c.get("text", "") for c in content).strip() or "(empty)"


def git_provenance(repo_root: Path) -> dict[str, str]:
    def run(*args: str) -> str:
        try:
            return subprocess.run(
                args,
                cwd=repo_root,
                capture_output=True,
                text=True,
                timeout=10,
                check=False,
            ).stdout.strip()
        except (OSError, subprocess.SubprocessError):
            return ""

    return {
        "source_repo": run("git", "config", "--get", "remote.origin.url"),
        "source_ref": run("git", "rev-parse", "--abbrev-ref", "HEAD"),
        "source_commit": run("git", "rev-parse", "HEAD"),
    }


# Directories under rules/ that must not be indexed.
#
# candidates/: machine-generated, explicitly inactive ("Review and move to
# rules/packages/<pkg>.yaml to activate"). 28 of its 42 files share a stem with
# a real package, and because add_rule upserts on a GLOBAL title, indexing them
# would overwrite the live package's entry with an unreviewed draft. The retired
# in-process plugin had exactly this bug — it is why the imported corpus carries
# two rows titled "SDL2 package rules".
EXCLUDED_DIRS = {"candidates"}


def iter_rule_files(
    rules_dir: Path, excluded: set[str] | None = None
) -> Iterator[tuple[Path, str]]:
    excluded = EXCLUDED_DIRS if excluded is None else excluded

    def allowed(path: Path) -> bool:
        rel = path.relative_to(rules_dir)
        return not (set(rel.parts[:-1]) & excluded)

    for path in sorted(rules_dir.rglob("*.yaml")):
        if allowed(path):
            yield path, "yaml"
    for path in sorted(rules_dir.rglob("*.md")):
        if allowed(path):
            yield path, "md"


def build_payloads(
    rules_dir: Path, repo_root: Path, excluded: set[str] | None = None
) -> tuple[list[dict[str, str]], list[str]]:
    """Summarize every rule file. Returns (payloads, skipped_paths)."""
    payloads: list[dict[str, str]] = []
    skipped: list[str] = []
    for path, kind in iter_rule_files(rules_dir, excluded):
        try:
            rel = str(path.relative_to(repo_root))
        except ValueError:
            rel = str(path)
        parsed = summarize_yaml(path, rel) if kind == "yaml" else summarize_md(path, rel)
        if not parsed or not parsed.get("title") or not parsed.get("content"):
            skipped.append(rel)
            continue
        payloads.append(parsed)
    return payloads, skipped
