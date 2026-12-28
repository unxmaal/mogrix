# Claude Instructions

**Process and enforcement are not in this file.** They are delivered at runtime
by the `mcm-hook` binary (`~/.local/bin/mcm-hook`, 10 events wired in
`.claude/settings.local.json`) and by the mcm-engine MCP server's own
instructions. The hook injects your working context at SessionStart, searches
the KB on every tool call, matches failures to known fixes, and denies tool
calls that violate stored rules — with the rule id in the refusal. Do not
re-litigate it here; if a behaviour needs enforcing, it belongs in the KB as a
rule, not as prose in this file.

What remains below is mogrix domain knowledge: facts about this codebase that no
hook can derive.

---

## INVARIANTS (non-negotiable)

- **NO FIXES OUTSIDE MOGRIX RULES**: Every fix goes into `rules/`, `compat/`, or
  `patches/`. If you `sed` a file during debugging, that fix MUST end up in a
  YAML rule. If it doesn't, you have failed.
- **NO INLINE C IN YAML**: C files go in `patches/packages/<pkg>/`, referenced
  via `add_source`. No heredocs generating .c/.h files in `prep_commands`.
- **FIX SCOPE MUST MATCH PROBLEM SCOPE**: One package fails → fix that package
  (skip, patch, or per-package rule). NEVER change a global default
  (`rpmmacros.irix`, `irix-cxx`, `generic.yaml`, compiler wrappers) to fix a
  local failure. Strategic decisions (libc++ migration, prefix change, LLVM
  upgrade) are NOT rollback candidates for tactical failures. A migration only
  gets rolled back on evidence of systemic incompatibility across many packages
  — not because one leaf package broke. When a package fails during a migration:
  skip it, file it for later, keep moving.
- **FILES ARE AUTHORITATIVE FOR BUILDS**: `mogrix convert` reads
  `rules/**/*.yaml` directly and never consults the knowledge store. mcm-engine
  5.x treats its own database as authoritative and will not read or write your
  files — the two models coexist only because nothing crosses over. Run
  `mogrix sync-rules` after editing rule files.
- **INVOCATION**: `uv run mogrix <command>`. No other invocation method works.

---

## Package Failure Protocol

Follow `rules/methods/package-failure-triage.md` EXACTLY.

Short version: read error → search the KB → fix in the package YAML → rebuild.
If it looks like a platform gap (compat headers, compiler wrappers, linker),
**SKIP the package** (`skip: true`) and log it. Do NOT modify shared
infrastructure to unblock a single package. Ever. Infrastructure changes happen
in dedicated sessions. After two failed fix attempts on any package, SKIP IT.

---

## Knowledge base

Served by the shared mcm-engine at **`http://192.168.8.88:8080/mcp`** (same box,
Docker + Postgres, ~45 projects). mogrix's rows are tagged `project=mogrix` /
`golang-irix`. `.claude/knowledge.db` is a historical archive only — do not read
it. `check_compat` lives on the **mogrix-test** server, not the knowledge server.

Two API facts the hook will not tell you:

- **`add_rule` requires `content`.** Since mcm-engine 4.0.1 (#233) the engine
  does not read rule files, and `add_rule` **refuses** a `file_path` with empty
  `content` ("Rule not added: no content"). `file_path` is only a label. A
  silent no-op here means your fix was never stored.
- **The rule index is PARTIAL.** Of ~869 indexed mogrix rules only ~17 carry
  real `content`; the rest are title/keyword stubs from the retired plugin,
  which never stored bodies. So search can match a package name and rule-key
  names but **not the text of a fix**. *A search miss does not mean no rule
  exists* — check `rules/packages/<pkg>.yaml` before concluding anything.
  (`mogrix sync-rules` fixes this but cannot currently complete: the engine
  escalates its `checkpoint` nudge to a hard block partway through a 329-file
  batch. Do not work around that by retrying, reconnecting, or calling
  `save_snapshot` to clear it.)

---

## Routing Table

| When you need to... | Read this |
|----------------------|-----------|
| Start a new package | `rules/methods/before-you-start.md` |
| Understand what generic.yaml handles | `rules/GENERIC_SUMMARY.md` |
| Run mogrix commands | `rules/methods/mogrix-workflow.md` |
| Add a compat function | `rules/methods/compat-functions.md` |
| Do deep systems/ABI work | `rules/methods/map-before-code.md` |
| Test on IRIX | `rules/methods/irix-testing.md` |
| Create patches | `rules/methods/patch-creation.md` |
| Do text replacement | `rules/methods/text-replacement.md` |
| Handle autoconf cross-compilation | `rules/methods/autoconf-cross.md` |
| Handle cmake cross-compilation | `rules/methods/cmake-cross.md` |
| Orchestrate batch builds | `rules/methods/task-tracking.md` |
| Debug linker issues | `rules/methods/linker-selection.md` |
| Understand IRIX quirks | `rules/methods/irix-quirks.md` |
| Port an app to Y2Linux (Innioasis Y2, not IRIX) | `rules/methods/y2linux-porting.md` |

Package-specific rules: `rules/packages/<package>.yaml`
Cross-package rules: `rules/generic.yaml`
Compat function registry: `compat/catalog.yaml` (use `check_compat`)
`rules/candidates/` is machine-generated and **inactive** — review and move a
file to `rules/packages/` to activate it. It is excluded from `sync-rules`.

---

## Where Fixes Go

| Fix type | Location |
|----------|----------|
| Missing compat function | `compat/catalog.yaml` + `compat/` |
| Package-specific fix | `rules/packages/<package>.yaml` |
| Package-specific C file | `patches/packages/<package>/` + `add_source` |
| Common cross-package pattern | `rules/generic.yaml` |
| Header fix | `compat/include/` then `mogrix sync-headers` |

---

## IRIX Quick Reference

- **Connection**: MCP tools (`irix_exec`, `irix_copy_to`, `irix_read_file`,
  `irix_par`). Never SSH as root directly.
- **Testing**: `test_binary host_mode=true` for N64 Go binaries. `test_bundle`
  for N32 mogrix bundles. No other method.
- **Shell**: `/bin/sh` only (not bash). No heredocs in `irix_exec` (csh). Use
  `LD_LIBRARYN32_PATH`.
- **No C compiler on IRIX**: everything is cross-compiled from the build host.
- **After editing compat headers**: `mogrix sync-headers`
- **Never extract bundles manually** — always use the `.run` installer. Manual
  extraction breaks directory structure, symlinks and wrapper scripts.

---

## Build Output and Long Debugs

- **Redirect build output.** Never let rpmbuild flood context; log to a file and
  have a sub-agent read it.
- **Delegate long debugs.** More than 2 failed fix attempts for the same error →
  spawn a sub-agent with the error text and file paths.

---

## Sub-Agent Rules

- **Monitoring and investigation agents use MANDATORY templates.** Copy the
  constraint block verbatim from `.claude/sub-agent-monitor-prompt.md` into
  every sub-agent prompt. Do not paraphrase or abbreviate.
- **Monitoring agents are READ-ONLY.** They may ONLY read logs, files, and git
  state. They may NEVER run builds, modify files, or commit.
- **Investigation agents are READ-ONLY.** They read and summarize; the PARENT
  applies any fix.
- **Only the orchestrator** may modify rule files, run builds, and commit.
- **If a sub-agent runs a build or modifies a file, that is a session failure.**
  These constraints exist because previous sessions had monitoring agents launch
  their own `mogrix rebuild-all` and revert rule file changes.
