# Runbook: LBreakoutHD on the Y2, hosted by Reborn

**Implements:** `y2linux_reborn.md`. If the two disagree, stop and ask the coordinator.
**Status:** 2026-12-22. Lanes J, E and H, and B1 and B2, are done and merged into `y2_initial`. O2 is done too. `br` has the state of every task; `tmp/y2/status.tsv` is no longer kept. On 2026-12-22 the owner said to proceed through the runbook without asking, unless hard blocked by something that needs them. The gates in 1.7 and the owner tasks still wait for the owner. The owner wants testing done in an emulator wherever that can replace waiting for the player.

Part 1 is for everyone. Part 2 is the contract that all code must match. Part 3 is the task list. Workers read Parts 1 and 2 and their own task, nothing else.

---

# Part 1: How to work

## 1.1 Roles

| Role | Does | Never does |
|---|---|---|
| **Owner** (the user) | Tasks marked `owner`. Opens each gate | |
| **Coordinator** (one Opus or Sonnet session) | Hands out tasks, runs `tdd-check`, merges, closes | Closes a task without running the check itself |
| **Worker** (Haiku or Sonnet subagent) | One task at a time, in its own worktree | Closes tasks, merges, pushes, edits this file |

Each task names the smallest suitable model. A Haiku task that gets stuck or is returned twice goes to Sonnet, then to the coordinator. The coordinator must not be a Haiku session.

## 1.2 Red, green, refactor

Every `code` task ends in **exactly two commits**:

1. **Red:** the tests, plus stubs just big enough for the tests to run. They must fail for the reason in the task's **Fails with** line. A stub that raises `NotImplementedError` or calls `todo!()` counts. A compile error, import error, fixture error or "0 tests ran" does not. Some listed tests may already pass, because they protect behaviour that exists; name them under `Already passing` in your report. At least one must fail.
2. **Green:** the smallest change that makes the tests pass. Tidy up before committing. **Do not edit the test files in this commit.**

If a test is wrong, throw both commits away and start the task again. Never weaken, skip or delete a test to get green. Never write a test that would pass without the feature.

`check` tasks add no features. They end in one commit holding any recipe, test or evidence file the task asks for. `owner` tasks need a person.

## 1.3 A worker's steps

```sh
# The coordinator gives you ID, for example E1
cd /home/edodd/projects/github/unxmaal/mogrix
git worktree add /mnt/build/y2/wt/$ID -b y2/$ID y2_initial
cd /mnt/build/y2/wt/$ID
export UV_FROZEN=1          # without it, uv rewrites uv.lock
export TMPDIR=/mnt/build/y2/tmp   # pytest's tmp_path would otherwise use /tmp
uv sync --extra ast --extra dev
```

`uv` also needs the link `/mnt/build/y2/wt/mcm-engine`, which O2 makes. Each shell command may start in a new shell, so begin each one with `cd <your worktree> && export UV_FROZEN=1 TMPDIR=/mnt/build/y2/tmp &&`.

For lanes S and L, begin each command with `cd <your worktree> && export UV_FROZEN=1 TMPDIR=/mnt/build/y2/tmp Y2_PREFIX=/mnt/build/y2/wt/$ID-prefix &&` instead, so that workers do not overwrite each other's libraries. Without `Y2_PREFIX` a build silently goes to the shared `/mnt/build/y2/prefix`.

1. Read your task. Read each existing file it names before you change it.
2. Search the knowledge base for the task's subject (`search` MCP tool of the `knowledge` server; load it with ToolSearch if it is not listed).
3. Write the tests listed under **Red**, and only those. Run the **Test** command and see them fail as **Fails with** says.
4. `git add` only the files you changed, then `git commit -m "red: $ID <what is tested>"`.
5. Do **Green**. Run the **Test** command and see it pass.
6. `git commit -m "green: $ID <what was added>"`.
7. Compare your work with the task line by line; whatever you did another way goes under `Differences from the task`. Then report this and stop:
   ```text
   ID: E2    DONE or STOPPED
   Commits: <red sha> <green sha>
   Red output: <the failure line that mattered>
   Already passing: <test names, or none>
   Green output: <the summary line>
   Facts checked: <file or document looked up, one per line>
   Differences from the task: <none, or what and why>
   ```

**Rules**

- Change only files listed under **Files**. If you need another, stop and report it.
- Do not guess. If a file, function, option or fact in the task does not match what you find, stop and report it. Do not redesign.
- If a value cannot be read, that is an error. Never make up a default.
- After two failed attempts at green on the same error, stop and report `STOPPED` with the error. Do not keep trying.
- If a test you did not write fails, stop and report it. Do not edit it.
- A task that builds a checker needs one bad input for each rule and one good input that passes.
- Never use `git stash`: all worktrees share it with the owner's own stashes. To see old behaviour, use `git worktree add --detach /mnt/build/y2/wt/$ID-old <commit>` and remove it afterwards.
- Stage files by name. Never use `git add -A` or `git add .`.
- Stop only processes you started, by process id, and leave none running.
- Run mogrix only as `uv run mogrix`. Do not write under `/tmp`; use `/mnt/build/y2` or the project's `tmp/`.
- Send long build output to a log file and read its last 50 lines.
- Do not push, publish, open issues, use `sudo`, or touch IRIX code, rules or machines.
- Commit messages carry no AI attribution. This is the owner's standing rule and overrides tool defaults.
- Never report a result you did not see.

## 1.4 The coordinator's loop

1. Pick tasks whose **Needs** are all closed. Run at most three workers at once, from different lanes, and never two whose **Files** overlap. Lanes **R** and **L** take one worker at a time, because their tasks edit the same files.
2. Give each worker sections 1.2 and 1.3, Part 2, the introduction of its lane and the full text of its task.
3. When it reports, run `uv run python tools/y2/tdd_check.py $ID`. Never accept the worker's word for test results. Before J1 and J2 exist, do the same checks by hand.
4. In lanes S and L, build again from the merged branch, because the shared `$W/prefix` holds whatever was built last. Read the diff. Is each test real? Would it fail if the feature broke? Break each new behaviour by hand, in a copy, and see a test fail. In the trial this found most of the faults that the green runs hid. Is each test named as already passing really a guard?
5. Merge with `git merge --no-ff y2/$ID` into `y2_initial`, then run the tests of the task and of every closed task in its lane, after building what they need. If it fails, undo the merge and return the task.
   To return a task, tell the worker exactly what is wrong. The worker goes back to the starting commit on its own branch and makes both commits again, so there are still only two.
6. Close the task and remove the worktree.
7. Store anything surprising with `add_knowledge` (project `mogrix`), not in a file.

**Starting this runbook is the owner's approval for two things:**

- Local commits on these branches. Pushing and publishing always need a separate yes.
- An exception to `CLAUDE.md`, which says only the orchestrator may edit rules, build and commit. Here workers may do so, only for their own task, in their own worktree, on Y2 files and the transform engine. The old rule still applies to all IRIX work and to monitoring and investigation agents.

Paste these two points into each worker's instructions, or it may rightly refuse.

## 1.5 Tracking with `br`

`br` (beads_rust 0.7.6) is at `~/.local/bin/br`, from the project's Linux release, as on the owner's Mac. Learn it from `br --help`.

**With `br`:** run everything from the main checkout, so all worktrees share one database.

| Purpose | Command |
|---|---|
| Set up | `br init` |
| Add a task | `br create "E1 Missing file fails" -t task -p 2 --description-file FILE` |
| "E2 needs E1" | `br dep add <E2 id> <E1 id>` (the waiting task comes first) |
| What is ready | `br ready --label queue --unassigned --json` |
| Claim | `br update <id> --claim --actor w1` (atomic; if it fails, take another) |
| Hand in | `br update <id> --append-notes "red <sha> green <sha>" --add-label review --remove-label queue` |
| Close, coordinator only | `br close <id>` |

- Give a task the `queue` label only when it is ready to be worked on.
- A claim never expires. The coordinator must release a dead worker's claim.
- Commit `.beads/issues.jsonl` and the config files that `br init` leaves unignored. `br` does not run git itself.
- Keep names, addresses and keys out of notes, because that file is committed.

**Without `br`:** the coordinator hands out tasks directly and records them in `tmp/y2/status.tsv` as `ID, state, worker, red, green`. Only the coordinator writes that file. Everything else stays the same.

## 1.6 Before each stage

The trials on 2026-12-22 covered J1, J2, E1, E2 and H1. Later tasks were only read, not tried. Before lanes S, L, R, P, D (from D2; D1 stands alone) and F each begin:

1. Run `tools/y2/check_facts.py` (J4).
2. Give the lane, Part 1, Part 2 and the code merged so far to a fresh Sonnet reader that is read-only and knows nothing else. Ask what it would have to guess, what contradicts, and which tests could pass without the feature.
3. Fix this file. If the reader found anything that would block a worker, read again.
4. Run the lane's first task alone before starting others beside it.

## 1.7 Gates

Work past a gate waits for the owner.

| Gate | Opens when | Blocks |
|---|---|---|
| **G1** Playable | Owner has played it in a browser and accepts readability and feel (L8) | Lane P. On 2026-12-23 the owner let L9, lane R and A1 start before it |
| **G2** Player | Owner names one player and agrees to it being erased (P1) | Rest of lane P |
| **G3** Firmware | Owner says yes to publishing our own Y2Linux images (F1) | Rest of lane F |
| **G4** Publish | Owner approves the exact files and text (W3) | W4 |

---

# Part 2: The contract

Refinements to the plan: the `.run` stub calls the same installer Reborn uses, so there is only one installer to test. Reborn's own screen timeout replaces a separate dimming rule.

## 2.1 Places

| What | Where |
|---|---|
| Large builds, caches, worktrees | `/mnt/build/y2/` (called `$W` below) |
| Upstream clones | `$W/src/Y2Linux`, `$W/src/Y2Reborn`, at tag `baseline-324`; the pinned Reborn is its branch `fork-main` |
| Transformed Reborn that workers test in, rewritten often | `$W/ours/Y2Reborn` |
| Player image build: Y2Linux with a transformed Reborn beside it | `$W/image/Y2Linux`, `$W/image/Y2Reborn` |
| Unpacked Y2Linux release, for the player's libraries | `$W/rootfs` |
| Built libraries | `$W/prefix/host`, `$W/prefix/arm` |
| Python code and tests | `mogrix/y2/`, `tests/y2/` |
| Host crate (Rust) | `targets/y2/apphost/` |
| Recipes | `targets/y2/<name>/recipe.yaml`, optional `transform.yaml` |
| Reborn rules | `targets/y2/reborn/transform.yaml`, new files in `targets/y2/reborn/files/` |
| Evidence | `docs/y2/evidence/<ID>.md` |

## 2.2 Host protocol, version 1

Reborn creates both objects and the app inherits them. No sockets or files have names.

- **`MOGRIX_HOST_FD`**: a `SOCK_SEQPACKET` Unix socket.
- **`MOGRIX_FB_FD`**: a memfd of 1,382,400 bytes: two 480×360 buffers of 691,200 bytes. Bytes are R, G, B, A. Rows are 1,920 bytes with no gap. The host seals it with `F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL`.

Every message is 8 bytes, little-endian: `u16 type, u16 a, i32 b`.

| Type | Name | From | Meaning |
|---|---|---|---|
| 1 | HELLO | app | `a` = 1, the protocol version. Must be first, within 5 seconds |
| 2 | FRAME | app | `a` = buffer 0 or 1 is ready |
| 101 | WELCOME | host | `a` = 1. The app may now send frames |
| 102 | RELEASE | host | `a` = buffer the app may draw in again |
| 103 | KEY | host | `a` = 1 Select or 2 Back; `b` = 1 down, 0 up |
| 104 | WHEEL | host | `b` = clicks, clockwise positive |
| 105 | CLOSE | host | Save and exit |
| 106 | VISIBLE | host | `b` = 1 or 0. At 0, stop drawing |

- The app owns both buffers at first. After FRAME it must not touch that buffer until RELEASE.
- The host copies the frame, sets every alpha byte to 255, then sends RELEASE.
- A wrong size, unknown type, bad flag, bad version or buffer number, a FRAME for a buffer the host already has, or a FRAME before WELCOME is a protocol error. The host kills the app.
- The host never blocks on the socket. If its send would block, it kills the app.

## 2.3 Starting and stopping an app

- **Environment:** cleared, then `MOGRIX_HOST_FD=3`, `MOGRIX_FB_FD=4`, `MOGRIX_APP_DIR`, `HOME` (the state folder), `PATH=/usr/bin:/bin`, `LD_LIBRARY_PATH=$MOGRIX_APP_DIR/lib`, `SDL_VIDEODRIVER=mogrix`, `SDL_RENDER_DRIVER=software`, `SDL_AUDIODRIVER=dummy`.
- **Process:** its own process group; user and group 990 on the player, unchanged in host tests; `no_new_privs`; parent-death signal `SIGKILL`, set **after** changing user; at most 256 open files; no core dumps. On the player also at most 64 processes; host tests skip this limit, because Linux counts all of the user's processes. Standard input is `/dev/null`; output goes to a log capped at 256 KiB.
- **Close:** send CLOSE, wait 2 seconds, then `SIGKILL` the process group. Always collect the exit status.
- **Memory:** the app raises its own `oom_score_adj` to 800 before it starts, so that a player short of memory ends the app and not Reborn.
- **Idle:** five minutes without input closes the app.

## 2.4 Buttons while an app runs

| Input | Result |
|---|---|
| Wheel | WHEEL to the app |
| Select down, up | KEY 1 down, up |
| Back, short | KEY 2 down then up, sent on release |
| Back, held | Close the app. Sends no KEY |
| Power, held | Quick Menu, with **Close App** first and selected |
| Power, short | Sleep, as normal. The app gets VISIBLE 0 |
| Play/Pause, Next, Previous | Control the music |
| Volume Up, Volume Down | Handled by Reborn, as normal |
| Screen off | Reborn's own screen-off layout: Power wakes; Select, Back and the wheel do nothing by default; media and volume keys work |

While the Quick Menu or any other Reborn dialog, alert, pairing question or keyboard is open, the app gets no input and is sent VISIBLE 0, then VISIBLE 1 when it closes. Its last frame stays behind the dialog. Toasts and the battery banner are not dialogs. A button belongs to whoever saw it go down, until it is released. An app that is hidden while Select is down gets SDL's release first and `SDL_WINDOWEVENT_HIDDEN` right after it, the order SDL uses when a window loses the keyboard. So a port that acts on the release must look for a waiting HIDDEN event first, or opening the Quick Menu gives a false click (A3).

## 2.5 The `.run` file

| Bytes | Content |
|---|---|
| 0 to 8191 | `sh` stub, padded with newlines |
| 8192 to 8255 | Ed25519 signature over bytes 8256 to 16383 |
| 8256 to 16383 | Manifest JSON, padded with newlines |
| 16384 to end | Payload, `tar.gz` |

```json
{"schema":1,"id":"lbreakouthd","name":"LBreakoutHD","version":"1.2.4","build":"0a1b2c3d",
 "abi":1,"arch":"armv7hf","exec":"bin/lbreakouthd","payload_size":123,"payload_sha256":"<64 hex>"}
```

- `id`: `[a-z0-9][a-z0-9-]{0,31}`, but not `state` or `y2player`. `name`: 1 to 32 characters, no control characters. `version`: `[0-9A-Za-z.+-]{1,32}`.
- `payload_sha256` is exactly 64 lower-case hex digits. `build` is its first 8 characters. `exec` is relative and plain: no `.`, `..`, empty part or slash at the end.
- `arch` is `armv7hf` on the player and `x86_64` in host tests. It must match the installer's own.
- The payload holds only regular files and folders: no links or devices, no absolute paths or `..`, at most 10,000 entries and 256 MiB unpacked.
- The stub contains: `command -v mogrix-app >/dev/null || { echo "This player needs the mogrix app host." >&2; exit 1; }`, then `exec mogrix-app install "$0"`.
- Signatures are made and checked with `openssl pkeyutl -rawin`, using the key at `/usr/share/mogrix/app-key.pub`. The private key is the owner's and never enters the repository. Tests make their own key.

## 2.6 Installed layout

```text
/data/mogrix/apps/<id>/<version>-<build>/{app.json,bin/,lib/,share/,licenses/}
/data/mogrix/apps/<id>/current -> <version>-<build>
/data/mogrix/apps/state/<id>/
```

Images up to T had `/data/apps`, which the player's own system uses too. `S89mogrix-appd` moves what is ours from there before anything looks for it (`mogrix-app adopt /data/apps`).

`app.json` is the manifest, written by the installer; a payload that has its own is refused. Names in `<id>/` that start with a dot are the installer's own. Installing goes: lock, check, unpack to `/data/mogrix/apps/.tmp-<id>`, sync, rename, switch `current` atomically, then keep only the current and previous release. It is refused if less than 96 MiB would stay free.

---

# Part 3: Tasks

Every task has the same fields so that `tdd_check.py` can read them. `Who` is haiku, sonnet, coordinator or owner.

**Order:** O, J and E first. Then H, S and B can run side by side. L follows S and B. R follows E, H and gate G1. P, D, F and W come last.

## Lane O: Setup

### O1 Install what needs the owner
- Kind: owner
- Who: owner
- Needs: none
- Do: Decide whether to install `br` here. Then run:
  `sudo apt-get install -y qemu-user-static python3-pyelftools android-sdk-libsparse-utils libdrm-dev libgbm-dev libegl-dev libgles-dev libdbus-1-dev libsqlite3-dev libasound2-dev libblkid-dev libavformat-dev libavcodec-dev libavutil-dev libavfilter-dev libswresample-dev libswscale-dev`
- Test: `qemu-arm-static --version && pkg-config --exists libdrm gbm egl glesv2 dbus-1 sqlite3 alsa libavcodec`

### O2 Create the work area and clones
- Kind: check
- Who: coordinator
- Needs: none
- Do: Commit `y2linux_reborn.md` and this file to `y2_initial`, so that worktrees contain them. Make `$W/{src,ours,wt,cache,prefix,logs,out,shots,tmp}`. Make the link `ln -s /home/edodd/projects/github/unxmaal/mcm-engine /mnt/build/y2/wt/mcm-engine`. Copy the unpacked release rootfs from `tmp/y2/rel/root` to `$W/rootfs`. Unpack the SDL2 and LBreakoutHD archives from `$W/cache` into `$W/src` (`SDL2-2.32.10`, `lbreakouthd-1.2.4`), make a test signing key with `openssl genpkey -algorithm ed25519 -out $W/test-key.pem`, and copy `tmp/y2/rb/facts.yaml` to `$W/facts.seed.yaml`. `mogrix/rule_index.py` is not in git, so `tests/test_rule_index.py` fails in every worktree: ask the owner to commit it. Clone `https://github.com/SchulzCode/Y2Linux.git` and `Y2Reborn.git` into `$W/src`, and check out `baseline-324` in both. Expected: Y2Linux `3447c914`, Y2Reborn `49c05d3b`. Record both commit ids in `docs/y2/evidence/O2.md`.
- Test: `git -C /mnt/build/y2/src/Y2Linux status --short && git -C /mnt/build/y2/src/Y2Reborn log -1 --format=%h`

### O3 Record the starting test results
- Kind: check
- Who: haiku
- Needs: O2
- Do: Run `uv run pytest -q` in the main checkout and save the summary to `docs/y2/evidence/O3.md`. On 2026-12-22 it was 472 passed and 1 failed (`test_convert_srpm_copies_compat_sources`). Do not fix that test here. Once the owner has committed `mogrix/rule_index.py`, run the same command in a fresh worktree; the result must be the same outside `tests/y2`. If it is not committed yet, record that and finish.
- Test: `uv run pytest -q --ignore tests/y2 --ignore tests/test_rule_index.py --deselect tests/test_srpm_handling.py::test_convert_srpm_copies_compat_sources`

### O4 Run unmodified Reborn's tests
- Kind: check
- Who: sonnet
- Needs: O1, O2
- Do: In `$W/src/Y2Reborn` run the test command. Save the pass count and any failures to `docs/y2/evidence/O4.md`. If FFmpeg code does not compile, Ubuntu's FFmpeg 6 is probably too old: build FFmpeg 9.0.2 from Y2Linux's pinned source into `$W/prefix/hostlibs`, set `PKG_CONFIG_PATH`, and record the exact commands.
- Test: `cd /mnt/build/y2/src/Y2Reborn && PKG_CONFIG_PATH=/mnt/build/y2/prefix/hostlibs/lib/pkgconfig LD_LIBRARY_PATH=/mnt/build/y2/prefix/hostlibs/lib CARGO_TARGET_DIR=/mnt/build/y2/out/reborn-host9 cargo test --workspace --locked --offline`

### O5 Build unmodified Y2Linux
- Kind: check
- Who: sonnet
- Needs: O1, O2, O7
- Do: In `$W/src/Y2Linux`, on a branch `y2-tools`, run `uv run python tools/y2/refresh_locks.py $W/src/Y2Linux`. Then, because `build.py` of a fresh clone reads the kernel's version before it fetches the kernel, run `PYTHONPATH=. python3 tools/production/prepare.py`. Then run `python3 tools/production/build.py --output out/y2-build --public` with output to `$W/logs/O5.log`. Follow `docs/BUILDING.md` sections 1 to 4. Both clones must be clean. Record the time, disk use and SHA-256 of `/usr/bin/reborn` in `docs/y2/evidence/O5.md`.
- Test: `test -x /mnt/build/y2/src/Y2Linux/out/y2-build/buildroot/target/usr/bin/reborn && test -s docs/y2/evidence/O5.md`

### O7 Keep Y2Linux buildable
- Kind: code
- Who: coordinator
- Needs: O2, J2
- Files: `tools/y2/refresh_locks.py`, `tests/y2/test_refresh_locks.py`
- Red: `test_a_package_that_is_gone_gets_the_current_one`, `test_a_package_that_is_still_there_is_kept_though_a_newer_one_exists`, `test_a_file_that_is_there_with_another_hash_is_refused`, `test_a_package_that_alpine_dropped_is_named`, `test_the_tree_is_committed_and_clean`, `test_a_dirty_tree_is_refused`.
- Fails with: `NotImplementedError` from the stubs
- Green: Y2Linux pins Alpine packages as build tools, and Alpine deletes a package when a newer one replaces it, so a fresh clone stops building within weeks. Change only the pins that are gone, and commit, because Y2Linux refuses a dirty tree. Nothing of these packages is in the image.
- Test: `uv run pytest -q tests/y2/test_refresh_locks.py`

### O6 Check signature support on the player's OpenSSL
- Kind: check
- Who: haiku
- Needs: O2
- Do: This passed by hand on 2026-12-22 with OpenSSL 4.0.3. Repeat it for the record. With the ARM `openssl` from the release rootfs (`/mnt/build/y2/rootfs`) under `qemu-arm-static -L /mnt/build/y2/rootfs`, make an Ed25519 key, sign a file and verify it with `pkeyutl -rawin`. Change one byte and confirm it is refused. Save the output to `docs/y2/evidence/O6.md`. If `-rawin` is missing, stop: the contract must change.
- Test: `grep -q "Signature Verified Successfully" docs/y2/evidence/O6.md`

## Lane J: Enforcing TDD

### J1 Read tasks from this file
- Kind: code
- Who: haiku
- Needs: O2
- Files: `tools/y2/tdd_check.py`, `tests/y2/__init__.py`, `tests/y2/test_tdd_check.py`
- Red: `test_parses_every_task`: `load_tasks(path)` returns a dict from ID to a `Task` with `id`, `title`, `kind`, `who`, `needs`, `files`, `red`, `fails_with`, `green`, `do` and `test`. Use a small sample with one task of each kind. `test_unknown_need_is_an_error`, `test_cycle_is_an_error`, `test_missing_field_is_an_error` (every task needs Kind, Who, Needs and Test; `code` also Files, Red, Fails with and Green; the others Do), `test_same_id_twice_is_an_error`: each raises `RunbookError` naming the task. `test_real_runbook_is_valid`: loads `y2linux_runbook.md`.
- Fails with: `NotImplementedError` from the `load_tasks` stub
- Green: Read only what follows the heading line that is exactly `# Part 3: Tasks`; this text also appears inside a task. Parse `### <ID> <title>` headings and `- Field:` lines. Return `Task` objects; `files` are the names in backticks `needs` is a list, empty for `none`, and `test` is the command without its backticks. An unknown Kind, Who or field name is an error. Fields may continue on indented lines. A field ends at the next field, heading or blank line.
- Test: `uv run pytest -q tests/y2/test_tdd_check.py`

### J2 Check red and green commits
- Kind: code
- Who: sonnet
- Needs: J1
- Files: `tools/y2/tdd_check.py`, `tests/y2/test_tdd_check_git.py`
- Red: Each test builds a small git repository in `tmp_path`: `test_good_pair_passes`, `test_one_commit_is_refused`, `test_three_commits_are_refused`, `test_first_message_must_start_with_red`, `test_second_message_must_start_with_green`, `test_red_that_passes_is_refused`, `test_red_with_an_import_error_is_refused`, `test_red_with_a_compile_error_is_refused`, `test_red_with_no_tests_is_refused`, `test_green_that_fails_is_refused`, `test_green_that_skips_the_test_is_refused`, `test_green_that_runs_no_tests_is_refused`, `test_green_that_skips_an_already_passing_test_is_refused`, `test_command_line_reports_ok_and_refused`, `test_green_that_edits_a_test_file_is_refused`, `test_file_outside_the_list_is_refused`, `test_dirty_worktree_is_refused`, `test_tests_passing_at_red_are_listed`, `test_check_task_needs_one_commit`, `test_owner_task_runs_only_its_test`, `test_files_may_be_globs`, `test_time_limit_is_enforced`.
- Fails with: `NotImplementedError` from the `check` stub
- Green: `check(repo, base, task)` looks at the commits since the branch left `base`. For kind `code` there must be two; it runs **Test** at each. For `check` there must be one, and Test must pass there. For `owner` it only runs Test. Run in a temporary worktree under `$W/wt`, with `UV_FROZEN=1`, after `uv sync --extra ast --extra dev` if the tree has a `uv.lock`, with `Y2_PREFIX` set to a new folder for each commit, so that red cannot use green's build, and with a time limit. Test files are those under a `tests/` folder or named `test_*.py` or `*_tests.rs`. Entries in **Files** may be glob patterns. Not a valid red: `error[E`, `could not compile`, `ImportError`, `ModuleNotFoundError`, `SyntaxError`, `errors during collection`, `no tests ran`, or no failed test in the output. Every test that failed or passed at red must be named as passed at green; exit code 0 alone is not enough. Print the names of tests that already pass at red. Command line: `tdd_check.py ID [--base BRANCH]`, exit 0 or 1 with the reason; the base defaults to `y2_initial`.
- Test: `uv run pytest -q tests/y2/test_tdd_check_git.py`

### J3 Load tasks into `br`
- Kind: code
- Who: haiku
- Needs: J1, O1
- Files: `tools/y2/load_br.py`, `tests/y2/test_load_br.py`
- Red: With a fake `br` script on `PATH` that logs its arguments: `test_creates_one_issue_per_task`, `test_dependency_argument_order` (waiting task first), `test_running_twice_adds_nothing`, `test_description_uses_a_file`.
- Fails with: the fake `br` log is empty
- Green: Confirm the options with `br --help` first. Read the new issue's id from `br create --json`. Create issues in dependency order and store ID to `br` id in `.beads/y2-ids.json`. Skip this task if the owner chose not to use `br`.
- Test: `uv run pytest -q tests/y2/test_load_br.py`

### J4 The runbook matches the real sources
- Kind: code
- Who: sonnet
- Needs: J1, O2
- Files: `tools/y2/facts.yaml`, `tools/y2/check_facts.py`, `tests/y2/test_facts.py`
- Red: On a small fake tree: `test_present_text_passes`, `test_missing_text_is_named`, `test_wrong_count_is_named`, `test_missing_file_is_named`, `test_missing_tree_is_an_error_not_a_pass`. Then `test_real_facts_hold`.
- Fails with: `NotImplementedError` from the `check_facts` stub
- Green: `facts.yaml` lists tree, file, text and count for every upstream function, option and line of code that lanes S, L, R and F name. Start from `$W/facts.seed.yaml`. The trees are `$W/src/Y2Reborn`, `Y2Linux`, `SDL2-2.32.10` and `lbreakouthd-1.2.4`. Run it again before lanes S, L, R and F begin and whenever a pin changes.
- Test: `uv run pytest -q tests/y2/test_facts.py`

## Lane E: Make the transform engine safe

All tests call `transform_project` or the CLI on small trees in `tmp_path`. The engine is `mogrix/source_transform.py`, `mogrix/ast_transforms.py` and `mogrix/text_transforms.py`.

### E1 Pin down today's good behaviour
- Kind: check
- Who: haiku
- Needs: O2
- Do: Write these tests in `tests/test_source_transform.py`. They protect existing users, so they pass from the start. One commit: `test: E1 ...`.
  - `test_text_replacement`, `test_text_replacement_all`, `test_remove_blocks`, `test_remove_blocks_without_include_end`, `test_remove_lines`, `test_rust_ast_replacement`: compare the whole file afterwards.
  - `test_dry_run_changes_nothing`: call `mogrix transform --dry-run` with `click.testing.CliRunner`. One rule of every kind, including `ast_transforms`. Every file is unchanged.
  - `test_check_only_changes_nothing`: call `mogrix transform --check-only` with `CliRunner`. Rules that would match, with a postcondition that already holds. Exit code 0, and every file is unchanged.
  - `test_check_only_reports_failure`: the same, with a postcondition that does not hold. Exit code 3.
- Test: `uv run pytest -q tests/test_source_transform.py`

### E2 AST failures stop the run
- Kind: code
- Who: haiku
- Needs: E1
- Files: `mogrix/ast_transforms.py`, `tests/test_transform_ast_errors.py`
- Red: Each of these must make the CLI exit 2 and name the file (or, when the `file` field is missing, the rule's position in the list): `test_missing_file`, `test_missing_file_field`, `test_invalid_query`, `test_no_grammar_for_extension`, `test_unknown_template`, `test_no_query_or_template`, `test_named_capture_not_found`, `test_unknown_action`, `test_unreadable_file` (mode 000). All of them exit 0 today. Two guards pass already and must keep passing: `test_no_match_is_a_count_error` (`expected_count: 1`, nothing matches: exit 2) and `test_expected_count_zero_allows_a_missing_file` (exit 0). Run every test through `mogrix transform` with `click.testing.CliRunner`.
- Fails with: exit code 0 where 2 is expected
- Green: At each of those places also append a `PatchError` to `stats.errors`. Do not fall back to another capture. Two limits: a query with no matches at all is a count problem, not a missing capture; and `expected_count: 0` means "may be absent", so with it a missing file stays allowed.
- Test: `uv run pytest -q tests/test_transform_ast_errors.py tests/test_source_transform.py`

### E3 A missing tree-sitter library stops the run
- Kind: code
- Who: haiku
- Needs: E2
- Files: `mogrix/source_transform.py`, `tests/test_transform_no_treesitter.py`
- Red: `test_ast_rules_without_treesitter_exit_2`: patch `ASTTransformEngine` to raise `RuntimeError`.
- Fails with: exit code 0 where 2 is expected
- Green: In `transform_project`, turn that exception into a `PatchError`.
- Test: `uv run pytest -q tests/test_transform_no_treesitter.py`

### E4 An unclosed block is an error, and errors say what is wrong
- Kind: code
- Who: haiku
- Needs: E3
- Files: `mogrix/source_transform.py`, `mogrix/ast_transforms.py`, `mogrix/text_transforms.py`, `tests/test_transform_unclosed_block.py`
- Red: `test_missing_end_marker_is_an_error_and_keeps_the_file` (today everything to the end of the file is deleted). `test_unreadable_block_file_is_an_error` and `test_non_utf8_block_file_is_an_error` (today `remove_blocks` skips both without a word). `test_missing_file_message_is_true` and `test_missing_treesitter_message_is_true`: the output says what went wrong (`File not found`, the `RuntimeError` text) and does not say `pattern not found`. One guard passes already: `test_count_error_text_is_unchanged` compares the exact text of a `PatchError` without a message. Run all but that guard through `mogrix transform` with `CliRunner`.
- Fails with: exit code 0, and the end of the file is gone
- Green: Work in `remove_blocks`. If the file ends inside a block, add a `PatchError` and do not write it. Give `PatchError` an optional last argument `message`. When set, its text is `  <context>: <message> in <file>` plus the rule file as today, without the pattern line; when empty, the text stays exactly as it is. Use it here, in `_record_failure`, and for the missing tree-sitter library.
- Test: `uv run pytest -q tests/test_transform_unclosed_block.py`

### E5 All or nothing
- Kind: code
- Who: sonnet
- Needs: E4
- Files: `mogrix/source_transform.py`, `mogrix/ast_transforms.py`, `mogrix/text_transforms.py`, `tests/test_transform_atomic.py`
- Red: `test_wrong_count_leaves_tree_unchanged`: compare a hash of every file before and after. `test_late_error_undoes_earlier_phases`. `test_deleted_file_is_restored`, `test_crash_in_a_phase_restores_the_tree` (naming a folder in `delete_files` raises an exception today, after earlier phases have written), `test_file_mode_and_symlinks_are_restored`. `test_missing_block_file_message_is_true`: `remove_blocks` on a missing file says `File not found`, not `pattern not found`. `test_success_still_writes`.
- Fails with: the tree's hash changed after a failed run
- Green: Add a small `Journal` to `mogrix/text_transforms.py`. `save(path)` keeps a file's bytes and mode before its first change; `created(path)` notes a new file or folder. `restore()` puts back the first and deletes the second. Pass it as an optional argument to every function that writes or deletes. If `stats.errors` is not empty after all phases, restore everything and skip postconditions. If a phase raises, restore everything and let the exception continue.
- Test: `uv run pytest -q tests/test_transform_atomic.py tests/test_source_transform.py`

### E6 Rules can add files
- Kind: code
- Who: haiku
- Needs: E5
- Files: `mogrix/source_transform.py`, `tests/test_transform_add_files.py`
- Red: With `add_files: [{from: files/x, to: src/x}]`: `test_adds_a_file`, `test_adds_a_folder`, `test_from_is_relative_to_the_rule_file`, `test_existing_target_is_an_error`, `test_target_outside_tree_is_an_error` (`..`, absolute and symlink), `test_missing_source_is_an_error`, `test_dry_run_adds_nothing`, `test_exclude_skips_names`, `test_undone_on_later_error` (a new file, a new folder, and new parent folders all disappear, and folders that existed stay).
- Fails with: the target file does not exist, because `add_files` is ignored
- Green: Add a phase after `delete_files`, inside the `try` in `transform_project`, that uses the `Journal`: call `created` for each new folder and file before making it. For a folder, `exclude: [names]` skips files and folders with those names.
- Test: `uv run pytest -q tests/test_transform_add_files.py`

### E7 Same input, same output, with a report
- Kind: code
- Who: haiku
- Needs: E6
- Files: `mogrix/source_transform.py`, `mogrix/ast_transforms.py`, `mogrix/text_transforms.py`, `mogrix/cli.py`, `tests/test_transform_report.py`
- Red: `test_two_clean_runs_give_identical_trees`, `test_report_lists_each_rule_and_match_count`, `test_failed_run_says_the_tree_was_restored` (no counts of changes, because they were undone), `test_failed_run_still_writes_the_report`.
- Fails with: `No such option: --report`, exit code 2 where 0 is expected
- Green: Add `--report FILE`, a JSON list of `{phase, file, expected, found}` with sorted keys, and null where a value does not apply. Collect the entries on `TransformStats`. After an error the CLI prints the errors and `No changes were made: the source tree was restored.` in place of the counts. Always start a transform from a fresh copy of the source; running twice on one tree is not supported.
- Test: `uv run pytest -q tests/test_transform_report.py`

### E8 Existing users still work
- Kind: check
- Who: haiku
- Needs: E7
- Do: Run the test command, which leaves out the two known problems from O3. The one existing user, `rules/transforms/opencode-strip.yaml`, cannot be run here because its source tree is not on this machine. Instead confirm that all seven of its AST rules set `expected_count: 1` and that each named capture appears in its query. Save results to `docs/y2/evidence/E8.md`.
- Test: `uv run pytest -q --ignore tests/y2 --ignore tests/test_rule_index.py --deselect tests/test_srpm_handling.py::test_convert_srpm_copies_compat_sources`

## Lane H: The app host crate

A standalone Rust library in `targets/y2/apphost/`, package `mogrix-apphost`, edition 2021, with the binary `mogrix-app`. Use exactly these dependencies, because Reborn has them vendored: `libc =0.2.177`, `serde =1.0.228` with derive, `serde_json =1.0.145`, `flate2 =1.1.5` with the same features as Reborn's `Cargo.toml`, `tar =0.4.44`. Keep `unsafe` in `sys.rs` (processes, sockets, memory) and `fsys.rs` (files). No function may panic on data from an app or a file. `tests/spawn_root.rs` shows how to test as root without real root: it runs itself again in a user namespace where user 990 exists. A test file that uses `testkit` starts with `#![cfg(feature = "testkit")]`, so that `Cargo.toml` needs no change. Run clippy with and without `--features testkit`. On the player `openssl` is 4.0.3; to test with it, use `/mnt/build/y2/bin/openssl-player`, which runs it in an emulator. Before each commit run `cargo +1.99.0 fmt`; before green also `clippy --all-targets -- -D warnings`.

### H1 Messages
- Kind: code
- Who: haiku
- Needs: O2
- Files: `targets/y2/apphost/Cargo.toml`, `targets/y2/apphost/Cargo.lock`, `targets/y2/apphost/.gitignore`, `targets/y2/apphost/src/*.rs`, `targets/y2/apphost/src/proto.rs`, `targets/y2/apphost/tests/proto.rs`
- Red: `exact_bytes_of_each_message`: compare with hand-written byte arrays, for example WHEEL -3 is `68 00 00 00 fd ff ff ff`. `round_trip`, `wrong_size_is_refused` (0, 7 and 9 bytes), `unknown_type_is_refused`, `bad_flag_is_refused` (a KEY or VISIBLE whose `b` is not 0 or 1), `host_refuses_host_messages`.
- Fails with: `todo!()` in `encode` and `decode`
- Green: In `lib.rs` declare every module now, each with an empty file: `proto`, `sys`, `surface`, `spawn`, `session`, `manifest`, `bundle`, `unpack`, `install`, `catalog`, `inbox`, `fsys`. Later tasks then never edit `lib.rs`. Then add enums `FromApp` and `ToApp` with `encode` and `decode`, as in section 2.2. Do not check version or buffer numbers here; H5 does.
- Test: `cargo +1.99.0 test --manifest-path targets/y2/apphost/Cargo.toml --test proto`

### H2 Shared memory
- Kind: code
- Who: sonnet
- Needs: H1
- Files: `targets/y2/apphost/src/sys.rs`, `targets/y2/apphost/src/surface.rs`, `targets/y2/apphost/tests/surface.rs`
- Red: `has_the_exact_size`, `cannot_be_shrunk_or_grown`, `copy_reads_the_chosen_buffer`, `copy_sets_alpha_to_255`, `buffer_2_is_refused`.
- Fails with: `todo!()` in `Surface::new`
- Green: `Surface::new()`, `Surface::fd()`, `Surface::copy_into(buffer, &mut Vec<u8>)`.
- Test: `cargo +1.99.0 test --manifest-path targets/y2/apphost/Cargo.toml --test surface`

### H3 A test app that misbehaves on request
- Kind: code
- Who: haiku
- Needs: H2
- Files: `targets/y2/apphost/src/sys.rs`, `targets/y2/apphost/src/bin/mogrix-testapp.rs`, `targets/y2/apphost/tests/testapp.rs`
- Red: Run it with a real socket and memfd. Each mode is its first argument:
  - `good`: `good_app_says_hello_and_draws`, `host_messages_are_logged`, `wheel_changes_the_colour`, `each_key_down_changes_the_colour`, `close_exits_0_and_saves_a_counter`.
  - `crash`: `crash_ends_by_a_signal`.
  - `freeze`: `freeze_ignores_close_and_stops_reading`.
  - `badmsg`: `badmsg_sends_7_bytes`.
  - `nohello`: `nohello_sends_nothing_and_is_still_running_after_1_second`.
  - `fork`: `fork_leaves_a_child_running`.
  - `reuse`: `reuse_sends_the_same_buffer_twice_back_to_back`.
  - `early`: `early_sends_frame_before_welcome`.
  - `badbuffer`: `badbuffer_sends_frame_2`.
  - `badversion`: `badversion_sends_hello_2`.
- Fails with: no HELLO arrives, because the stub exits at once
- Green: Append every host message to `$HOME/messages`, one line each (`KEY 1 1`, `WHEEL -3`, `VISIBLE 0`), so later tests can see them. `fork` writes the child's process id to `$HOME/child`. Every mode except `freeze` and `fork` exits 0 when the socket closes. Put the app's side of the socket and memory mapping in `sys.rs`. Take the mode from its first argument. Save the counter in `$HOME/counter`.
- Test: `cargo +1.99.0 test --manifest-path targets/y2/apphost/Cargo.toml --test testapp`

### H4 Starting a process
- Kind: code
- Who: sonnet
- Needs: H3
- Files: `targets/y2/apphost/src/sys.rs`, `targets/y2/apphost/src/spawn.rs`, `targets/y2/apphost/src/bin/mogrix-testapp.rs`, `targets/y2/apphost/tests/spawn.rs`
- Red: Add a `report` mode to the test app that writes its environment, limits, group, open file numbers and `NoNewPrivs` to a file. `environment_is_exactly_the_contract`, `only_expected_files_are_open` (0 to 4), `own_process_group`, `limits_are_set`, `no_new_privs_is_on`, `missing_program_is_an_error_not_a_panic`, `log_stops_at_256_kib`, `app_dies_with_its_parent` (start through a helper process and kill that).
- Fails with: `todo!()` in `spawn`
- Green: `spawn(SpawnSpec) -> io::Result<App>`. After `fork`, call only async-signal-safe functions. A thread drains the app's output into the log and drops what is over the cap. Set the parent-death signal last, then check the parent is still alive.
- Test: `cargo +1.99.0 test --manifest-path targets/y2/apphost/Cargo.toml --test spawn`

### H5 Running session
- Kind: code
- Who: sonnet
- Needs: H4
- Files: `targets/y2/apphost/src/sys.rs`, `targets/y2/apphost/src/session.rs`, `targets/y2/apphost/tests/session.rs`
- Red: Using the test app: `hello_then_welcome_then_frames`, `release_follows_each_frame`, `no_hello_in_5_seconds_ends_it`, `bad_message_ends_it`, `reused_buffer_ends_it`, `frame_before_welcome_ends_it`, `buffer_2_ends_it`, `wrong_version_ends_it`, `crash_is_reported`, `poll_never_blocks` (under 5 ms with a frozen app).
- Fails with: `todo!()` in `Session::poll`
- Green: The `reuse` app sends its two frames in separate calls, so the test must let both arrive before the first `poll` after WELCOME. `Session::start(SpawnSpec, now)` and `Session::poll(now) -> Vec<Event>`, with events `Frame` and `Ended(Reason)`. After `Frame`, `frame() -> &[u8]` holds the newest pixels. `poll` reads every waiting message before it sends any RELEASE, so a reused buffer is always caught. Take the time as an argument so tests need no sleeps. Expose `fd() -> BorrowedFd<'_>` for the main loop, because Reborn forbids `unsafe`.
- Test: `cargo +1.99.0 test --manifest-path targets/y2/apphost/Cargo.toml --test session`

### H6 Closing, freezing and idling
- Kind: code
- Who: sonnet
- Needs: H5
- Files: `targets/y2/apphost/src/sys.rs`, `targets/y2/apphost/src/session.rs`, `targets/y2/apphost/tests/session_close.rs`, `targets/y2/apphost/tests/session_leaks.rs`
- Red: `polite_close`, `frozen_app_is_killed_after_2_seconds`, `children_are_killed_too`, `no_zombie_is_left`, `idle_5_minutes_closes`, `input_resets_idle`, `full_socket_ends_it`, `drop_kills_the_app`, `hundred_sessions_leak_no_files` (count `/proc/self/fd`; put it alone in `session_leaks.rs`, because other tests also open files).
- Fails with: `todo!()` in `close`
- Green: `kill` reaches only the app's process group; a program that leaves the group with `setsid` survives. That is accepted for now, because apps are signed. Add `close(now)`, `send_key`, `send_wheel`, `set_visible` and `Drop`.
- Test: `cargo +1.99.0 test --manifest-path targets/y2/apphost/Cargo.toml --test session_close --test session_leaks`

### H7 Manifest rules
- Kind: code
- Who: haiku
- Needs: H1
- Files: `targets/y2/apphost/src/manifest.rs`, `targets/y2/apphost/tests/manifest.rs`
- Red: `good_manifest_parses`, `each_missing_field_is_refused` (a loop that names the field), `unknown_field_is_refused`, `wrong_schema_is_refused`, `bad_id_is_refused` (empty, upper case, 33 characters, a slash, a leading dash), `reserved_id_is_refused` (`state`, `y2player`), `bad_name_is_refused` (empty, 33 characters, a control character), `bad_version_is_refused`, `bad_exec_is_refused` (absolute, `..`, empty), `wrong_arch_is_refused`, `wrong_abi_is_refused`, `build_must_match_the_hash`, `bad_sha256_is_refused` (63 and 65 characters, upper case, and `../../..` plus 56 more characters with a matching `build`, because `build` becomes a folder name), `wrong_type_is_refused` (a loop over every field), `not_json_is_refused` (empty, cut short, an array), `more_than_8128_bytes_is_refused`, `trailing_newlines_are_allowed`.
- Fails with: `todo!()` in `Manifest::parse`
- Green: `Manifest::parse(&[u8]) -> Result<Manifest, ManifestError>`. Ignore trailing newlines and refuse unknown fields.
- Test: `cargo +1.99.0 test --manifest-path targets/y2/apphost/Cargo.toml --test manifest`

### H8 Check a `.run` file
- Kind: code
- Who: sonnet
- Needs: H7
- Files: `targets/y2/apphost/src/bundle.rs`, `targets/y2/apphost/src/testkit.rs`, `targets/y2/apphost/src/lib.rs`, `targets/y2/apphost/Cargo.toml`, `targets/y2/apphost/tests/bundle.rs`
- Red: The module `testkit`, behind a Cargo feature of that name, makes a fresh key and builds signed `.run` files; Reborn's tests use it later. `good_bundle_verifies`, `changed_manifest_is_refused`, `changed_payload_is_refused`, `other_key_is_refused`, `short_file_is_refused`, `extra_bytes_are_refused`, `missing_openssl_is_an_error`, `stub_is_never_run` (the stub would create a marker file).
- Fails with: `todo!()` in `Bundle::open`
- Green: `Bundle` offers `manifest()`, `manifest_bytes()` and `payload() -> impl Read`. `testkit` lets the caller choose id, version, arch, exec and the files. `Bundle::open(path, key)`. Check the signature, then size and hash. `Bundle::open_with(path, key, openssl)` takes the program's path for tests. No hash crate is available: compute SHA-256 by feeding the payload to `openssl dgst -sha256 -r` on standard input. Open the file once and use that handle throughout, so it cannot be swapped.
- Test: `cargo +1.99.0 test --manifest-path targets/y2/apphost/Cargo.toml --features testkit --test bundle`

### H9 Unpack safely
- Kind: code
- Who: sonnet
- Needs: H8
- Files: `targets/y2/apphost/src/bundle.rs`, `targets/y2/apphost/src/unpack.rs`, `targets/y2/apphost/tests/unpack.rs`
- Red: `unpacks_files_and_modes` (755 if executable, otherwise 644), `dotdot_is_refused`, `absolute_path_is_refused`, `symlink_is_refused`, `hard_link_is_refused`, `device_is_refused`, `too_many_entries_is_refused`, `too_much_data_is_refused`, `truncated_archive_is_refused`, `payload_changed_after_the_check_is_refused` (overwrite bytes in place, same length, after `Bundle::open`), `bytes_after_the_archive_are_hashed_too`, `missing_exec_is_refused`, `exec_without_execute_bit_is_refused`, `nothing_is_written_outside_the_target`.
- Fails with: `todo!()` in the unpack function
- Green: The function is `unpack(bundle: &Bundle, target: &Path, limits: &Limits) -> Result<(), UnpackError>`; `target` must not exist yet, and is removed again on any error. While unpacking, pass the whole compressed stream, also what the unpacker does not consume, through a second `openssl dgst` and compare it with `payload_sha256` before returning. Take the limits as an argument, so tests can use small ones. Check each entry before writing. Count bytes while unpacking; do not trust the header.
- Test: `cargo +1.99.0 test --manifest-path targets/y2/apphost/Cargo.toml --features testkit --test unpack`

### H10 Install, update and remove
- Kind: code
- Who: sonnet
- Needs: H9
- Files: `targets/y2/apphost/src/fsys.rs`, `targets/y2/apphost/src/unpack.rs`, `targets/y2/apphost/src/install.rs`, `targets/y2/apphost/tests/install.rs`
- Red: `fresh_install_layout`, `folders_are_0755_under_umask_077`, `state_folder_belongs_to_the_app_user`, `update_switches_current_and_keeps_one_old`, `same_build_again_is_fine`, `failed_update_keeps_the_old_one`, `leftover_tmp_is_cleaned`, `second_installer_waits_or_fails_cleanly`, `low_space_is_refused` (free space passed in as a function), `remove_keeps_state`, `remove_with_state`, `stop_after_each_step_leaves_a_working_app` (loop over an injected failure at every step).
- Fails with: `todo!()` in the install function
- Green: To check space, read the archive once to add up the file sizes, with a measuring pass in `unpack.rs` that shares its checks; at least 96 MiB must remain after subtracting that total. Set modes explicitly, because Reborn runs with umask 077. Create `state/<id>`, mode 700, owned by the user passed in: 990 on the player, the current user in tests. One test passes another user's number and expects a permission error. Another, `state_folder_belongs_to_user_990_when_root`, runs as root in a user namespace, as `tests/spawn_root.rs` does. Follow section 2.6. Replace `current` by renaming a new symlink over it.
- Test: `cargo +1.99.0 test --manifest-path targets/y2/apphost/Cargo.toml --features testkit --test install`

### H11 List installed apps
- Kind: code
- Who: haiku
- Needs: H10
- Files: `targets/y2/apphost/src/catalog.rs`, `targets/y2/apphost/tests/catalog.rs`
- Red: `lists_by_name`, `missing_folder_is_empty`, `broken_app_is_skipped_and_others_shown`, `current_pointing_outside_is_skipped`, `state_and_dot_folders_are_ignored`.
- Fails with: `todo!()` in `installed`
- Green: `installed(root) -> Vec<Installed>`.
- Test: `cargo +1.99.0 test --manifest-path targets/y2/apphost/Cargo.toml --features testkit --test catalog`

### H12 The `mogrix-app` command
- Kind: code
- Who: haiku
- Needs: H11
- Files: `targets/y2/apphost/src/fsys.rs`, `targets/y2/apphost/src/bundle.rs`, `targets/y2/apphost/src/manifest.rs`, `targets/y2/apphost/src/bin/mogrix-app.rs`, `targets/y2/apphost/tests/cli.rs`
- Red: `install_list_remove` with `--root DIR --key FILE`, `bad_file_exits_1_with_one_clear_line`, `no_arguments_prints_help_and_exits_2`.
- Fails with: exit code 101 from the stub's `todo!()`
- Green: The app user is 990 when running as root, otherwise the current user. `--root` and `--key` may stand before or after the command. Commands `install`, `list`, `remove [--with-state]`. Defaults come from Part 2.
- Test: `cargo +1.99.0 test --manifest-path targets/y2/apphost/Cargo.toml --features testkit --test cli`

### H13 Lint and build for ARM
- Kind: check
- Who: haiku
- Needs: H6, H12, B2
- Do: Use `cargo +1.99.0` throughout. Run `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` in the crate. Build release binaries for `armv7-unknown-linux-gnueabihf` with the B2 compiler as linker. Run `mogrix-app` and `mogrix-testapp` with no arguments under `/mnt/build/y2/bin/qemu-arm-static -L /mnt/build/y2/rootfs`. Save the output to `docs/y2/evidence/H13.md`.
- Test: `cargo +1.99.0 clippy --manifest-path targets/y2/apphost/Cargo.toml --all-targets -- -D warnings`

### H14 Let the app go first when memory runs out
- Kind: code
- Who: coordinator
- Needs: H13
- Files: `targets/y2/apphost/src/sys.rs`, `targets/y2/apphost/tests/spawn.rs`
- Red: `the_app_is_ended_before_reborn`: the started app's `/proc/PID/oom_score_adj` is 800 and the test's own is unchanged.
- Fails with: the value is that of the parent
- Green: In the child, before it changes user (after that Linux may refuse), write `800` to `/proc/self/oom_score_adj` with plain `open` and `write` calls. Raising it needs no rights. A failure is ignored. It belongs here, because Reborn's architecture guard forbids `/proc` paths.
- Test: `cd targets/y2/apphost && cargo +1.99.0 test --offline --features testkit`

## Lane S: Pretend player and SDL2 backend

**Where things are.** The prefix is `mogrix.y2.recipe.prefix_dir("host")`, which follows `Y2_PREFIX`. Each transformed source stays in `<prefix>/src/<name>/`. The pretend player is `HostSim` in `mogrix/y2/hostsim.py` (S1). The test app is `targets/y2/apphost/target/debug/mogrix-testapp`. Programs find our SDL2 through `LD_LIBRARY_PATH`, which is `$MOGRIX_APP_DIR/lib`, so run them with `MOGRIX_APP_DIR` set to the prefix or to a full copy of the app. This computer has no SDL2 headers of its own.

**Recipes.** The format is checked by `mogrix/y2/recipe.py`; read it first. Required: `name` (the folder's name), `version` (quoted), `source` (full URL), `sha256`, `licenses` (paths inside the source) and `steps`. Optional: `needs` and, for apps, `app`. Each step is its own `sh -e -c` in the unpacked source folder. Steps get only the variables that `_step_environment` in `mogrix/y2/build.py` sets, among them `$PREFIX`, `$TARGET`, `$HOST`, `$STAGE`, `$JOBS` and `$CMAKE_ARGS` (use it without quotes). The archives are already in `/mnt/build/y2/dl/<sha256>`, so a wrong URL would not show: check it with `curl -sIL`. CMake projects take these three steps, plus their own options: `cmake -S . -B build -DCMAKE_BUILD_TYPE=Release $CMAKE_ARGS ...`, `cmake --build build -j "$JOBS"`, `cmake --install build`.

**Rules (`transform.yaml`).** Read `mogrix/source_transform.py` and `mogrix/text_transforms.py`. A text replacement has `file`, `match`, `replace` and `expected_count`. It changes only the first match unless `all: true` is set, even when `expected_count` is higher: use `all: true` whenever `expected_count` is above 1.

### S1 Pretend player in Python
- Kind: code
- Who: sonnet
- Needs: H3, B1
- Files: `mogrix/y2/hostsim.py`, `tests/y2/test_hostsim.py`
- Red: Against `mogrix-testapp`: `test_first_frame_arrives`, `test_wheel_changes_frame`, `test_close_returns_exit_code_0`, `test_protocol_error_is_raised`, `test_save_png` (check the size and one pixel), `test_exit_kills_a_frozen_app`, `test_release_can_be_held_back`, `test_disconnect_leaves_the_app_running` (in `freeze` mode; `good` ends when the socket closes), `test_app_starts_as_the_contract_says` (in `report` mode: environment, open files, process group, limits, `no_new_privs`), `test_wait_frame_times_out`, `test_latest_frame_is_not_an_old_one`, `test_wait_stable_returns_the_settled_picture`.
- Fails with: `NotImplementedError` from `HostSim`
- Green: `wait_frame` returns the 691,200 RGBA bytes and `close()` the exit code. The app's output goes to `log_path`, which is `<home>/app.log`; later test programs report through it. With `auto_release=False` the test calls `release(buffer)` itself. `disconnect()` closes only the socket. `LD_LIBRARY_PATH` follows `MOGRIX_APP_DIR` when a test changes that. `HostSim` applies all of section 2.3; `env` adds to or replaces those values. By default it answers every FRAME with RELEASE, also during `close()`. `tap` holds the button for 100 ms. `HostSim(argv, home, env=None, auto_release=True)` as a context manager. Unless `env` sets it, `MOGRIX_APP_DIR` is the folder above the program's own folder. One background thread reads the socket and answers; all methods may be called from any thread. `wait_frame(timeout=5)` returns the next frame that arrives after the call and raises `TimeoutError` if none does. `latest_frame()` returns the newest frame, or None. `wait_stable(quiet=0.5, timeout=10)` returns the picture once it has not changed for `quiet` seconds, also while equal frames keep coming. `frames` counts the frames received. `buffer(n)` returns the current bytes of a buffer, also one the app holds. A protocol error raises `ProtocolError`, and an app that ended by itself raises `AppEnded`, from whichever method is called next. Exit codes are as in `subprocess`: negative for a signal. `close()` kills the process group after 2 seconds. Other methods: `key(code, down)`, `tap(code)`, `wheel(n)`, `visible(on)`, `close()`, `save_png(path)`. Use `os.memfd_create`, `socket.socketpair` and `zlib`. Add no new dependencies.
- Test: `cargo +1.99.0 build --manifest-path targets/y2/apphost/Cargo.toml && uv run pytest -q tests/y2/test_hostsim.py`

### S2 SDL2 recipe
- Kind: check
- Who: haiku
- Needs: B1
- Do: Write `targets/y2/sdl2/recipe.yaml` for SDL 2.32.10, from the `libsdl-org/SDL` release archive. File `SDL2-2.32.10.tar.gz`, SHA-256 `5f5993c530f084535c65a6879e9b26ad441169b3e25d789d83287040a9ca5165`. URL: `https://github.com/libsdl-org/SDL/releases/download/release-2.32.10/SDL2-2.32.10.tar.gz`. `name: sdl2`, `licenses: [LICENSE.txt]`. SDL refuses to be built inside its source folder, so keep the `build` folder. Use CMake with `-DSDL_RPATH=OFF -DSDL_STATIC=OFF -DSDL_TEST=OFF -DSDL_X11=OFF -DSDL_WAYLAND=OFF -DSDL_KMSDRM=OFF -DSDL_OPENGL=OFF -DSDL_OPENGLES=OFF -DSDL_VULKAN=OFF -DSDL_DUMMYVIDEO=ON -DSDL_DUMMYAUDIO=ON`. Build for `host`.
- Test: `uv run mogrix y2 build sdl2 --target host && test -e ${Y2_PREFIX:-/mnt/build/y2/prefix}/host/lib/libSDL2-2.0.so.0`

### S3 Backend: connect and draw
- Kind: code
- Who: sonnet
- Needs: S1, S2, E6
- Files: `targets/y2/sdl2/recipe.yaml`, `targets/y2/sdl2/transform.yaml`, `targets/y2/sdl2/files/SDL_mogrixvideo.c`, `targets/y2/sdl2/files/SDL_mogrixvideo.h`, `tests/y2/sdlapp.c`, `tests/y2/conftest.py`, `tests/y2/test_sdl_video.py`
- Red: `sdlapp.c` is a small SDL program with one mode per test. `test_display_is_480x360`, `test_window_pixels_reach_the_host` (red, green and blue corners in the right places and byte order), `test_software_renderer_works_when_accelerated_is_asked_for`, `test_never_draws_into_an_unreleased_buffer` (with `auto_release=False`, read the held buffer with `buffer(n)` while the program keeps drawing, and see that it does not change), `test_driver_not_offered_without_MOGRIX_HOST_FD` (a guard that passes at red; run the program directly, not through `HostSim`).
- Fails with: SDL reports that video driver `mogrix` is not available
- Green: Copy the shape of SDL's `src/video/dummy/`; its framebuffer functions are in `SDL_nullframebuffer.c`. Implement `CreateWindowFramebuffer`, `UpdateWindowFramebuffer` and `DestroyWindowFramebuffer`. If both buffers are with the host, wait up to 100 ms, then drop the frame. Give the new window mouse and keyboard focus. Add the two files with `add_files`, to `src/video/mogrix/`, and add that folder to CMake's sources as is done for `dummy`. While it waits for WELCOME or RELEASE it may read other messages: keep those in a queue for `PumpEvents` (S4) and lose none. Register `MOGRIX_bootstrap` through `transform.yaml`, next to every place that handles `DUMMY` video: `CMakeLists.txt` near line 1251, `include/SDL_config.h.cmake` (`SDL_VIDEO_DRIVER_DUMMY`), `src/video/SDL_sysvideo.h` and the list in `src/video/SDL_video.c`. Put it before `DUMMY_bootstrap`.
- Test: `uv run mogrix y2 build sdl2 --target host && uv run pytest -q tests/y2/test_sdl_video.py`

### S4 Backend: wheel and buttons in menus
- Kind: code
- Who: sonnet
- Needs: S3
- Files: `targets/y2/sdl2/files/SDL_mogrixvideo.c`, `tests/y2/sdlapp.c`, `tests/y2/test_sdl_keys.py`, `tests/y2/conftest.py`, `tests/y2/sdlrun.py`, `tests/y2/test_sdl_video.py`
- Red: `test_wheel_clockwise_is_down_taps` (WHEEL 3 gives three down and up pairs), `test_wheel_back_is_up_taps`, `test_select_is_return`, `test_back_is_escape`.
- Fails with: the program sees no key events
- Green: Read the socket without blocking in `PumpEvents`.
- Test: `uv run mogrix y2 build sdl2 --target host && uv run pytest -q tests/y2/test_sdl_keys.py`

### S5 Backend: wheel and Select in play
- Kind: code
- Who: sonnet
- Needs: S4
- Files: `targets/y2/sdl2/files/SDL_mogrixvideo.c`, `tests/y2/sdlapp.c`, `tests/y2/test_sdl_relative.py`, `tests/y2/conftest.py`, `tests/y2/sdlrun.py`
- Red: In relative mouse mode: `test_wheel_moves_the_mouse_sideways`, `test_pixels_per_click_from_MOGRIX_WHEEL_PIXELS` (default 16), `test_select_is_the_left_button`, `test_works_with_the_relative_warp_hint_on` (LBreakoutHD sets it), `test_changing_mode_while_select_is_down_releases_the_right_thing`.
- Fails with: no mouse movement is reported
- Green: Provide `SetRelativeMouseMode`. Do not provide `WarpMouse`: `ShouldUseRelativeModeWarp` in `src/events/SDL_mouse.c` then ignores the warp hint. Decide by `SDL_GetRelativeMouseMode()`.
- Test: `uv run mogrix y2 build sdl2 --target host && uv run pytest -q tests/y2/test_sdl_relative.py`

### S6 Backend: close and hide
- Kind: code
- Who: haiku
- Needs: S5
- Files: `targets/y2/sdl2/files/SDL_mogrixvideo.c`, `tests/y2/sdlapp.c`, `tests/y2/test_sdl_lifecycle.py`, `tests/y2/conftest.py`, `tests/y2/sdlrun.py`
- Red: `test_close_is_a_quit_event`, `test_no_frames_while_hidden` (with a program that redraws all the time), `test_hidden_and_shown_window_events`, `test_fullscreen_window_stays_480x360_when_hidden` (it first waits for the HIDDEN event), `test_last_frame_is_sent_when_shown_again`, `test_host_disappearing_is_a_quit_event`, `test_host_disappearing_while_drawing_does_not_kill_the_program` (a send that fails before the end of file is seen is a quit too; Linux gives no `SIGPIPE` for this kind of socket, so `MSG_NOSIGNAL` cannot be tested).
- Fails with: no quit event arrives
- Green: VISIBLE 0 and 1 deliver `SDL_WINDOWEVENT_HIDDEN` and `SDL_WINDOWEVENT_SHOWN` with `SDL_PushEvent`. Do not use `SDL_SendWindowEvent`: it leaves fullscreen and changes the window's size. SDL's renderer goes on drawing while hidden on Linux, so the backend must drop those frames and keep the last. A dropped frame also waits up to 100 ms, or until a message comes, so that a hidden app does not draw at full speed and drain the battery (`test_a_hidden_program_draws_slowly`). Handle CLOSE, VISIBLE and end of file on the socket. VISIBLE 0 also lets go of a held Select and Back, because their up may never come (`test_hiding_lets_go_of_held_buttons`).
- Test: `uv run mogrix y2 build sdl2 --target host && uv run pytest -q tests/y2/test_sdl_lifecycle.py`

### S7 Play in a browser
- Kind: code
- Who: sonnet
- Needs: S1
- Files: `mogrix/y2/play.py`, `mogrix/y2/cmd_play.py`, `tests/y2/test_play.py`
- Red: `test_page_loads`, `test_stream_sends_png_frames`, `test_posted_wheel_and_keys_reach_the_app`, `test_listens_on_localhost_by_default`, `test_stops_the_app_on_exit`.
- Fails with: `NotImplementedError` from the server stub
- Green: The tests use `mogrix-testapp`. `uv run mogrix y2 play <recipe or program path>`, using only Python's `http.server`. An argument with a `/` is a program path; anything else is a recipe name. `HOME` is `$W/play/<name>`, kept between runs. A browser that connects late gets the newest frame at once. The page shows the screen at real size and at double size. The mouse wheel is the click wheel, at most one click each 31 ms. Enter is Select and Escape is Back. Arguments after a program path go to the program. For a recipe name, run its `exec` from the host prefix, with `MOGRIX_APP_DIR` set to that prefix.
- Test: `cargo +1.99.0 build --manifest-path targets/y2/apphost/Cargo.toml && uv run pytest -q tests/y2/test_play.py`

### S8 A quick Select in play
- Kind: code
- Who: coordinator
- Needs: L6, S6
- Files: `targets/y2/sdl2/files/SDL_mogrixvideo.c`, `tests/y2/test_sdl_relative.py`, `tests/y2/test_sdl_lifecycle.py`, `tests/y2/test_lbreakouthd_play.py`
- Red: `test_a_quick_select_is_seen_down_once`, `test_a_lost_host_is_told_after_a_quick_select`, and `test_a_quick_select_launches_the_ball` without its `xfail` mark.
- Fails with: the button is never seen down
- Green: When Select goes down and up in one `PumpEvents` in play, leave the up and all that follows it for the next one. In menus, which read events, nothing changes.
- Test: `uv run mogrix y2 build lbreakouthd --target host && uv run pytest -q tests/y2/test_sdl_relative.py tests/y2/test_lbreakouthd_play.py`

### S9 Waiting for events costs nothing
- Kind: code
- Who: sonnet
- Needs: S8, A5
- Files: `targets/y2/sdl2/files/SDL_mogrixvideo.c`, `targets/y2/puzzles/files/sdlfe.c`, `tests/y2/sdlapp.c`, `tests/y2/test_sdl_wait.py`
- Red: `test_waiting_does_not_wake` (a program in `SDL_WaitEvent`, in `SDL_WaitEventTimeout` with 60 s, and hidden: under 2 wakeups a second each, counted over 3 s in every thread's `/proc/<pid>/task/*/status`), `test_an_event_ends_the_wait` (wheel, key, CLOSE, VISIBLE and a host that goes away, each within 50 ms), `test_a_short_timeout_is_kept` (100 ms, neither early nor 50 ms late), `test_an_event_from_another_thread_ends_the_wait` (`SDL_PushEvent` from a thread, and from an `SDL_AddTimer` callback), `test_a_message_read_while_drawing_is_not_slept_on`, `test_a_quit_that_is_due_again_comes`, `test_a_picture_that_had_to_wait_is_sent`.
- Fails with: about 900 wakeups a second
- Green: Without `WaitEventTimeout` in the driver, SDL looks for events every millisecond, in every app. Give the device `WaitEventTimeout` and `SendWakeupEvent`; SDL uses the first only if both are there, and a window exists. Wait with `poll` on the socket and on an `eventfd`, which `SendWakeupEvent` writes to. Return at once if messages are already queued; wait no longer than until a quit is due again; a host that is gone leaves its socket readable for ever, so do not poll it then. Then take out `wait_event` and `MOGRIX_HOST_FD` from `sdlfe.c`: a program must not read the driver's socket behind its back.
- Test: `uv run mogrix y2 build sdl2 --target host && uv run mogrix y2 build puzzles --target host && uv run pytest -q tests/y2/test_sdl_wait.py tests/y2/test_sdl_lifecycle.py tests/y2/test_sdl_relative.py tests/y2/test_sdl_keys.py tests/y2/test_puzzles.py tests/y2/test_puzzles_look.py`

### S10 Sound keys reach SDL apps
- Kind: code
- Who: sonnet
- Needs: S9, N3
- Files: `targets/y2/sdl2/files/SDL_mogrixvideo.c`, `tests/y2/sdlapp.c`, `tests/y2/test_sdl_sound_keys.py`, `mogrix/y2/hostsim.py`
- Red: `test_quiet_is_the_audio_stop_key`, `test_play_next_and_previous_are_media_keys`, `test_they_arrive_while_hidden`, `test_they_end_a_wait`, `test_a_key_held_when_hidden_comes_up_once`, `test_an_app_without_sound_sees_no_change`
- Fails with: no key event comes
- Green: QUIET (107) is `SDL_SCANCODE_AUDIOSTOP` down and up. KEY 3, 4 and 5 are `SDL_SCANCODE_AUDIOPLAY`, `AUDIONEXT` and `AUDIOPREV`, down and up as sent. The pretend player can send all four.
- Test: `uv run mogrix y2 build sdl2 --target host && uv run pytest -q tests/y2/test_sdl_sound_keys.py tests/y2/test_sdl_wait.py tests/y2/test_sdl_lifecycle.py tests/y2/test_sdl_relative.py`

### S11 A fast spin moves farther
- Kind: code
- Who: sonnet
- Needs: S10, L7, L10
- Files: `targets/y2/sdl2/files/SDL_mogrixvideo.c`, `tests/y2/test_sdl_relative.py`, `tests/y2/test_lbreakouthd_play.py`, `tests/y2/lbhelpers.py`
- Red: `test_a_fast_spin_moves_farther`, `test_slow_clicks_move_the_same_as_before`, `test_turning_back_starts_slow_again`, `test_a_pause_starts_slow_again`, `test_the_wheel_in_a_menu_is_not_changed`, `test_a_fast_spin_crosses_in_8_to_16_clicks`
- Fails with: each click moves 16 pixels, however fast it comes
- Green: the owner on a real player, 2026-12-25: "it takes a LONG time to get from side to side". In relative mouse mode a click counts for more when others in the same direction came just before it: with n clicks in the last 200 ms, itself included, n of 1 or 2 is 1 time `MOGRIX_WHEEL_PIXELS`, 3 is 1.75, 4 is 2.5, and 5 or more is 3 times. A click the other way, or 200 ms without one, starts at 1 again; so does leaving relative mode, hiding, and a new window. The clicks of one message count one by one. No fraction of a pixel is lost over a spin. The player's fastest spin gives a click every 31 to 55 ms.
- Test: `uv run mogrix y2 build sdl2 --target host && uv run mogrix y2 build lbreakouthd --target host && uv run pytest -q tests/y2/test_sdl_relative.py tests/y2/test_lbreakouthd_play.py`

## Lane B: Building and bundling

### B1 Recipes and the build command
- Kind: code
- Who: sonnet
- Needs: J1, E7
- Files: `mogrix/y2/__init__.py`, `mogrix/y2/cli.py`, `mogrix/y2/cmd_build.py`, `mogrix/y2/recipe.py`, `mogrix/y2/build.py`, `mogrix/y2/toolchain.py`, `mogrix/cli.py`, `tests/y2/test_recipe.py`, `tests/y2/test_build.py`
- Red: `test_good_recipe`, `test_each_missing_field_is_named`, `test_wrong_sha256_stops_before_unpacking`, `test_archive_cannot_write_outside`, `test_transform_is_applied`, `test_steps_run_in_order_with_target_environment`, `test_prefix_comes_before_system_libraries`, `test_failed_step_shows_the_log_path`, `test_failed_transform_stops_the_build`, `test_unchanged_recipe_is_not_rebuilt`, `test_change_in_recipe_transform_files_or_a_needed_recipe_rebuilds`, `test_new_cmd_file_becomes_a_command`. Use a tiny local archive as the source.
- Fails with: `NotImplementedError` from the recipe and build stubs
- Green: `transform_project` does not raise: treat any entry in `stats.errors`, or a failed postcondition, as a failed build. The command is `uv run mogrix y2 build <name> [--target host|arm]`, with `host` as default. It reads `targets/y2/<name>/recipe.yaml`, first builds what `needs` names, and installs into `$W/prefix/<target>`. `toolchain.environment(target)` returns the step variables; here it knows only `host`. Fields: `name`, `version`, `source`, `sha256`, `steps`, `needs`, `licenses`, and for apps `app` with `id`, `name` and `exec`. `source` is a URL, which may be `file://`. `licenses` are paths inside the unpacked source, copied to `$PREFIX/share/licenses/<name>/`. Steps are shell lines given `$PREFIX`, `$TARGET`, `$CC`, `$CXX`, `$HOST` (the compiler's triplet, for `configure --host`), `$STAGE` (an empty folder), `$JOBS` and `$CMAKE_ARGS` (install prefix, search path and, for ARM, the cross-compiling settings). `PATH`, `PKG_CONFIG_PATH`, `CPPFLAGS` and `LDFLAGS` name `$PREFIX` first, so builds find our SDL2 and `sdl2-config`, not the system's. Keep each unpacked, transformed source in `$PREFIX/src/<name>/`, because tests read it. The rebuild key covers `recipe.yaml`, the `transform.yaml` beside it, everything in `files/`, and the keys of the needed recipes. If `Y2_PREFIX` is set, it replaces `$W/prefix`. `mogrix/y2/cli.py` loads `command` from every `mogrix/y2/cmd_*.py`, so later tasks never edit it. In `mogrix/cli.py` add only the import and `main.add_command`.
- Test: `uv run pytest -q tests/y2/test_recipe.py tests/y2/test_build.py`

### B2 ARM compiler
- Kind: code
- Who: haiku
- Needs: B1
- Files: `mogrix/y2/toolchain.py`, `mogrix/y2/cmd_toolchain.py`, `targets/y2/toolchain.yaml`, `tests/y2/test_toolchain.py`, `tests/y2/test_build.py`
- Red: `test_wrong_hash_is_refused`, `test_environment_points_at_the_arm_compiler`, `test_flags_are_cortex_a7_hard_float`. Mark `test_hello_world_runs_under_qemu` as `slow`; it must print hello from C and from C++.
- Fails with: `NotImplementedError` from the toolchain stub
- Green: `uv run mogrix y2 toolchain` fetches Bootlin `armv7-eabihf--glibc--stable-2026.08-1`, checks the SHA-256 recorded in `targets/y2/toolchain.yaml` and unpacks it to `$W/toolchain`. Take that hash from the `.sha256` file Bootlin publishes beside it. Add `arm` to `toolchain.environment`, and in the red commit take `arm` out of `test_unknown_target_is_one_line`. Run the command once before the slow test, which uses `/mnt/build/y2/bin/qemu-arm-static`. Flags: `-mtune=cortex-a7 -mfpu=neon-vfpv4 -mfloat-abi=hard`, and `-static-libgcc -static-libstdc++` when linking.
- Test: `uv run pytest -q tests/y2/test_toolchain.py`

### B3 Check what a program needs
- Kind: code
- Who: haiku
- Needs: B2
- Files: `mogrix/y2/elfcheck.py`, `tests/y2/test_elfcheck.py`
- Red: Small programs are compiled in a fixture. `test_good_arm_program`, `test_wrong_architecture_is_refused`, `test_good_host_program`, `test_unlisted_library_is_refused_and_named`, `test_library_in_the_bundle_is_accepted`, `test_too_new_glibc_is_refused`, `test_build_paths_in_rpath_are_refused`.
- Fails with: `NotImplementedError` from the check stub
- Green: `check(folder, arch, max_glibc="2.44")` reads the output of `readelf`. The glibc test passes a lower `max_glibc`. Allowed firmware libraries for `armv7hf`: `libc.so.6`, `libm.so.6`, `libpthread.so.0`, `libdl.so.2`, `librt.so.1` and `ld-linux-armhf.so.3`. For `x86_64`: the same with `ld-linux-x86-64.so.2`, plus `libstdc++.so.6` and `libgcc_s.so.1`.
- Test: `uv run pytest -q tests/y2/test_elfcheck.py`

### B4 Write the `.run` file
- Kind: code
- Who: sonnet
- Needs: B1, H7
- Files: `mogrix/y2/bundle.py`, `tests/y2/test_bundle.py`
- Red: `test_offsets_match_the_contract`, `test_manifest_fields`, `test_signature_verifies_with_openssl`, `test_same_input_gives_identical_payload` (fixed times, owners and order), `test_links_are_stored_as_files`, `test_missing_license_is_an_error`, `test_missing_key_is_an_error`, `test_stub_without_mogrix_app_says_so_and_exits_1` (run it with `sh`), `test_stub_never_reads_the_payload_as_script`.
- Fails with: `NotImplementedError` from `make_run`
- Green: `make_run(staged_dir, manifest, key, out)`. The caller's manifest has `id`, `name`, `version`, `arch` and `exec`; `make_run` adds the rest. An empty or absent `licenses/` is an error. Take the key path from `MOGRIX_Y2_KEY`.
- Test: `uv run pytest -q tests/y2/test_bundle.py`

### B5 Python and Rust agree
- Kind: code
- Who: haiku
- Needs: B4, H12
- Files: `tests/y2/test_bundle_roundtrip.py`, `mogrix/y2/bundle.py`
- Red: Write the test through a helper `bundle_for_test(tmp_path)` that is only a stub in the red commit. `test_run_installs_through_its_own_stub`: put `mogrix-app` on `PATH` through a wrapper that adds `--root` and `--key`, then run the `.run` with `sh`. `test_changed_byte_is_refused`: try one byte in each of the four sections; a changed byte in the stub is allowed, because it is not signed.
- Fails with: `NotImplementedError` from `bundle_for_test`
- Green: Implement the helper in `mogrix/y2/bundle.py` and fix any disagreement on the Python side. If the fault is in Rust, stop and report.
- Test: `cargo +1.99.0 build --manifest-path targets/y2/apphost/Cargo.toml && uv run pytest -q tests/y2/test_bundle_roundtrip.py`

### B6 The bundle command
- Kind: code
- Who: haiku
- Needs: B3, B5
- Files: `mogrix/y2/bundle.py`, `mogrix/y2/cmd_bundle.py`, `tests/y2/test_bundle_cmd.py`
- Red: `test_bundle_collects_program_libraries_data_and_licenses`, `test_elfcheck_failure_stops_it`, `test_host_target_uses_x86_64`, `test_unneeded_libraries_are_left_out`.
- Fails with: `No such command 'bundle'`
- Green: Collect `exec`, the libraries it needs from the prefix, `share/<id>/` and the licenses. `uv run mogrix y2 bundle <app> [--target host|arm]` writes `$W/out/<id>-<version>-<build>.run` (`$Y2_PREFIX/out` if that is set) and prints its SHA-256.
- Test: `cargo +1.99.0 build --manifest-path targets/y2/apphost/Cargo.toml && uv run pytest -q tests/y2/test_bundle_cmd.py`

## Lane L: LBreakoutHD

One worker at a time. All tests run the game in the pretend player. Pictures go to `$W/shots/<ID>/`, and the worker must look at them.

**Where things are.** The prefix is `mogrix.y2.recipe.prefix_dir("host")`, which follows `Y2_PREFIX`. Each transformed source stays in `<prefix>/src/<name>/`. The pretend player is `HostSim` in `mogrix/y2/hostsim.py` (S1). The test app is `targets/y2/apphost/target/debug/mogrix-testapp`. Programs find our SDL2 through `LD_LIBRARY_PATH`, which is `$MOGRIX_APP_DIR/lib`, so run them with `MOGRIX_APP_DIR` set to the prefix or to a full copy of the app. This computer has no SDL2 headers of its own.

**Recipes.** The format is checked by `mogrix/y2/recipe.py`; read it first. Required: `name` (the folder's name), `version` (quoted), `source` (full URL), `sha256`, `licenses` (paths inside the source) and `steps`. Optional: `needs` and, for apps, `app`. Each step is its own `sh -e -c` in the unpacked source folder. Steps get only the variables that `_step_environment` in `mogrix/y2/build.py` sets, among them `$PREFIX`, `$TARGET`, `$HOST`, `$STAGE`, `$JOBS` and `$CMAKE_ARGS` (use it without quotes). The archives are already in `/mnt/build/y2/dl/<sha256>`, so a wrong URL would not show: check it with `curl -sIL`. CMake projects take these three steps, plus their own options: `cmake -S . -B build -DCMAKE_BUILD_TYPE=Release $CMAKE_ARGS ...`, `cmake --build build -j "$JOBS"`, `cmake --install build`.

**Rules (`transform.yaml`).** Read `mogrix/source_transform.py` and `mogrix/text_transforms.py`. A text replacement has `file`, `match`, `replace` and `expected_count`. It changes only the first match unless `all: true` is set, even when `expected_count` is higher: use `all: true` whenever `expected_count` is above 1.

### L1 Its three SDL libraries
- Kind: check
- Who: haiku
- Needs: S2, B1
- Do: Write recipes for the three libraries below, from the `libsdl-org` release archives. Name them `sdl2_image`, `sdl2_ttf` and `sdl2_mixer`, each with `needs: [sdl2]` and `licenses: [LICENSE.txt]`; `sdl2_ttf` also lists `external/freetype/LICENSE.TXT` and FreeType's own `docs/FTL.TXT`. The URLs are `https://github.com/libsdl-org/<SDL_image|SDL_ttf|SDL_mixer>/releases/download/release-<version>/<SDL2_image|SDL2_ttf|SDL2_mixer>-<version>.tar.gz`. Build for `host`.
  - SDL2_image 2.8.12, SHA-256 `393f5efb50536ec13ca4f4affb69cc9966d3c3f969e6c5e701faddf9f9785381`. Keep `SDL2IMAGE_BACKEND_STB` and `SDL2IMAGE_PNG` on. Turn off `SDL2IMAGE_SAMPLES` and the AVIF, JXL, TIF and WEBP options.
  - SDL2_ttf 2.24.0, SHA-256 `0b2bf1e7b6568adbdbc9bb924643f79d9dedafe061fa1ed687d1d9ac4e453bfd`. `SDL2TTF_VENDORED=ON`, `SDL2TTF_HARFBUZZ=OFF`, `SDL2TTF_SAMPLES=OFF`.
  - SDL2_mixer 2.8.2, SHA-256 `938dff531d00ace2296557a6599abe6f34599e2f34f0a4a08a397e2ccac8b8f7`. Keep `SDL2MIXER_WAVE` on. Turn off `SDL2MIXER_SAMPLES` and the CMD, FLAC, GME, MOD, MP3, MIDI, OPUS, VORBIS and WAVPACK options. For Vorbis use `-DSDL2MIXER_VORBIS=OFF`.
- Test: `for r in sdl2_image sdl2_ttf sdl2_mixer; do uv run mogrix y2 build $r --target host || exit 1; done`

### L2 Build the game unchanged
- Kind: check
- Who: haiku
- Needs: L1
- Do: Write `targets/y2/lbreakouthd/recipe.yaml` for 1.2.4 from `https://sourceforge.net/projects/lgames/files/lbreakouthd/lbreakouthd-1.2.4.tar.gz/download`, SHA-256 `4732c3852ba0030fecca65689591ac582c86af46b1a21b274640ffc6cd8fc826`. Because the build sets `CFLAGS` and `CXXFLAGS`, configure adds no optimisation of its own: export both with ` -O2` added before running it, or the game is far too slow. `needs: [sdl2, sdl2_image, sdl2_ttf, sdl2_mixer]`, `licenses: [COPYING]`. Use its `configure` with `--prefix=$PREFIX --disable-nls`, and for ARM also `--host=$HOST`: `if [ "$TARGET" = arm ]; then set -- --host="$HOST"; fi; ./configure "$@" ...`. Under `app` set `id: lbreakouthd`, `name: LBreakoutHD` and `exec: bin/lbreakouthd`. Its data belongs in `share/lbreakouthd`. Make no source changes yet.
- Test: `uv run mogrix y2 build lbreakouthd --target host && test -x ${Y2_PREFIX:-/mnt/build/y2/prefix}/host/bin/lbreakouthd`

### L3 Find its data from the app folder
- Kind: code
- Who: sonnet
- Needs: L2, E7
- Files: `targets/y2/lbreakouthd/recipe.yaml`, `targets/y2/lbreakouthd/transform.yaml`, `tests/y2/lbhelpers.py`, `tests/y2/test_lbreakouthd_start.py`, `targets/y2/lbreakouthd/files/mogrix_datadir.h`
- Red: `test_runs_from_a_moved_folder`: copy `bin/`, `lib/` and `share/lbreakouthd/` elsewhere, rename the original `share/lbreakouthd` in the prefix while the test runs (and restore it afterwards), set `MOGRIX_APP_DIR`, and expect a first frame within 10 seconds that is not one flat colour. `test_starts_a_level_from_a_moved_folder`. `test_writes_only_under_home`: make the app folder read-only and check that config and high scores are in `$HOME/.lbreakouthd`.
- Fails with: no first frame from the moved folder, because the data folder is fixed at build time and has been renamed
- Green: Put what L4 to L7 will need in `lbhelpers.py`: start the game with a fresh or given `HOME`, wait for the settled menu, move to a menu item and select it, start a game and wait until it can be played, read the config file, save a picture. After every fade the game throws away all input for up to half a second, and a menu item's highlight and tooltip fade in over about a second, so before each click and each comparison wait with `wait_stable(quiet=1.5)`. A running game never stands still: there, wait for a condition instead. Configure with `--datadir=/nonexistent --localstatedir=/nonexistent`, install with `make install DESTDIR=$STAGE`, then copy `$STAGE/nonexistent/lbreakouthd` to `$PREFIX/share/` and `$STAGE$PREFIX/bin/lbreakouthd` to `$PREFIX/bin/`. The data can then only be found through `MOGRIX_APP_DIR`. Through rules, make every use of `DATADIR` look in `$MOGRIX_APP_DIR/share/lbreakouthd`, and do the same for `SRC_DIR` in `libgame/levels.c`. It is used in `selectdlg.cpp`, `tools.cpp`, `clientgame.cpp`, `view.cpp`, `theme.cpp` and `theme.h`. `hiscores.cpp` falls back to `$HOME` by itself, because `/nonexistent` is not writable. Keep that. Keep high scores and settings under `$HOME`.
- Test: `uv run mogrix y2 build lbreakouthd --target host && uv run pytest -q tests/y2/test_lbreakouthd_start.py`

### L4 Y2 defaults
- Kind: code
- Who: haiku
- Needs: L3
- Files: `targets/y2/lbreakouthd/transform.yaml`, `tests/y2/test_lbreakouthd_defaults.py`, `tests/y2/lbhelpers.py`
- Red: `test_first_run_config`: after one start and stop, the written config says Classic theme, fullscreen, relative motion, sound off and player "Player". `test_picture_fills_480x360`: no edge row or column of the menu is all one colour (an unused border is painted 2,2,2 and not black). `test_menu_draws_at_most_70_frames_a_second`: count frames over 2 seconds in a settled menu.
- Fails with: the written config has the upstream defaults
- Green: Change the defaults in the `Config` constructor in `src/config.cpp` through rules: `player_names[0]`, `rel_motion`, `sound`, `gp_enabled` and the theme. The values: `player_names[0] = "Player"`, `rel_motion = 1`, `sound = 0`, `gp_enabled = 0`, `theme = "Classic"`; check them all in the written config, and check that `theme_id` ends up matching. The menu loop in `View::runMenu` calls `SDL_Delay(10)` only `if (config.fps)`, because it counts on the display to slow it down. Ours does not, so make it wait 16 ms always, or the menu drains the battery.
- Test: `uv run mogrix y2 build lbreakouthd --target host && uv run pytest -q tests/y2/test_lbreakouthd_defaults.py`

### L5 Menus and starting a game
- Kind: code
- Who: sonnet
- Needs: L4
- Files: `targets/y2/lbreakouthd/transform.yaml`, `tests/y2/test_lbreakouthd_menu.py`, `tests/y2/lbhelpers.py`
- Red: `test_wheel_moves_the_selection` (the picture changes and changes back), `test_select_starts_a_game`, `test_menu_item_counts`: turn the wheel until the picture repeats; the main menu has 4 items, New Game 3 and Settings 4. `test_select_changes_difficulty`, `test_changed_setting_survives_restart`.
- Fails with: the item count is too high
- Green: Through rules in `createMenus` in `src/view.cpp`, keep only these items and drop everything that needs a keyboard or mouse:
  - Main: New Game, Resume Game, Settings, Quit.
  - New Game: Start Original Levels, Difficulty, Back.
  - Settings (the old Advanced menu, now directly under Main): Paddle Style, Ball Layer, Bonus Levels, Back.
  Never leave two separators together, or one first or last. `graphicsMenu` must still point to a real menu. The Advanced menu's own Back item leads to `mOptions`, which can no longer be reached: point it at `rootMenu.get()`. Remove "Press H during game for highscores." from `renderMenu`. Buttons the player lacks must not be needed by a default: `return_on_click` 0 returns stuck balls by itself, so keep it. List items change only on Left, Right or a mouse button, so in `MenuItemRange::handleEvent` in `src/menu.h` make Return act like Right.
- Test: `uv run mogrix y2 build lbreakouthd --target host && uv run pytest -q tests/y2/test_lbreakouthd_menu.py`

### L6 Playing with the wheel
- Kind: check
- Who: sonnet
- Needs: L5
- Do: Write `tests/y2/test_lbreakouthd_play.py`, finding the paddle by comparing pictures, and only once the game can be played, because clicks during the opening fade are lost: `test_wheel_moves_paddle_both_ways`, `test_paddle_crosses_in_15_to_40_clicks`, `test_select_launches_the_ball`. By calculation, 16 pixels a click crosses in about 25 clicks, so these should pass at once. The game reads the fire button once a frame from its state, so a Select whose down and up come in one read never fires: test a short press too (`test_a_quick_select_launches_the_ball`, down and up sent together). If it fails, fix it test-first in the SDL driver in a task of its own, by handing on the up only in the next PumpEvents. If the count is wrong, change the `motion_mod` default in `src/config.cpp` through a rule and commit both together.
- Test: `uv run mogrix y2 build lbreakouthd --target host && uv run pytest -q tests/y2/test_lbreakouthd_play.py`

### L7 Pause and quit without a keyboard
- Kind: code
- Who: sonnet
- Needs: L6
- Files: `targets/y2/lbreakouthd/transform.yaml`, `tests/y2/test_lbreakouthd_quit.py`, `tests/y2/lbhelpers.py`, `targets/y2/lbreakouthd/files/mogrix_quit.h`
- Red: `test_back_pauses_and_back_again_resumes`, `test_back_then_select_leaves_the_game`, `test_no_text_mentions_y_n` (no `_("...")` string in the transformed `src/view.cpp`), `test_every_waiting_screen_can_be_left` (messages, high scores and game over), `test_close_saves_and_exits_within_2_seconds`, `test_high_score_survives_restart` (first put a chart with very low scores in `$HOME`; lose every life, then press Back at "Buy Continue?", because quitting early saves the game and not the score), `test_close_works_at_every_moment` (in a menu, a fade, a message, a prompt, a held Escape and play), `test_hidden_pauses_the_game`, `test_close_during_a_prompt_is_not_a_yes` (at "Buy Continue?": the score is not spent and is in the high scores), `test_close_during_play_keeps_the_game` (also during a fade and at a message between lives: the save file exists afterwards and Resume Game works). Tests that lose lives park the paddle at one side and choose Hard; give them their own long time limit, share one run where possible, and never depend on where the ball goes. Pausing, resuming, leaving a game and leaving the waiting screens already work upstream: list those as guards that pass at red.
- Fails with: "y/n" is still on screen, and a close during a prompt counts as yes
- Green: `waitForConfirmation()` in `src/sdl.cpp` already takes Return as yes and Escape as no, so only the wording needs a rule: change "y/n" in `src/view.cpp` to "Select: quit. Back: keep playing." At "Buy Continue?" it is "Select: continue. Back: end game." At "Restart level?", which needs a keyboard to reach, it is "Select: restart. Back: keep playing." Fix one bug: `waitForConfirmation()` returns -1 when the app is asked to quit, and `View::showInfo` turns that into yes. At "Buy Continue?" that spends the whole score. After Escape the same function waits only for the key to come up and ignores everything else, so a close there is lost: handle `SDL_QUIT` in that loop too. A close must mean no, set `quitReceived`, and leave the game. Make quitting stick everywhere: `waitForInputRelease` and `waitForKey` flush all events and can lose `SDL_QUIT`, and `run()` looks only at `leave`. The simplest way to lose neither `SDL_QUIT` nor `SDL_WINDOWEVENT_HIDDEN` is an `SDL_AddEventWatch` callback that records them when they are posted, whatever is flushed later. Whichever way you choose, check for `SDL_QUIT` before flushing, leave `run()` when `quitReceived` is set, and skip fades from then on, because scores are saved only after them. After its loop `run()` deletes the saved game unless `resumeLater` is set, so a close that is not game over must set `resumeLater` too; a close at "Buy Continue?" is game over and must record the score. One bonus asks for a click on a brick, which the wheel cannot do; see that a press of Select or Back ends that state, so that nobody is stuck in it. `SDL_DestroyWindow` posts `SDL_WINDOWEVENT_HIDDEN` too: that must not open the prompt. On `SDL_WINDOWEVENT_HIDDEN` during play, open the Quit prompt, which pauses the game.
- Test: `uv run mogrix y2 build lbreakouthd --target host && uv run pytest -q tests/y2/test_lbreakouthd_quit.py`

### L10 A quick Select counts again
- Kind: code
- Who: coordinator
- Needs: L7, S9
- Files: `targets/y2/lbreakouthd/transform.yaml`, `tests/y2/test_lbreakouthd_play.py`
- Red: `test_a_quick_select_while_turning_launches_the_ball`; `test_a_quick_select_launches_the_ball` (S8) fails too, since L7.
- Fails with: no ball fired
- Green: In play, L7's `mogrix_quit_asked()` reads the events and `SDL_PollEvent` then reads them again, so a press can come and go before the game looks at the button. Take the event with `SDL_PeepEvents`, which reads nothing new. Any later change to the game runs all of its tests.
- Test: `uv run mogrix y2 build lbreakouthd --target host && uv run pytest -q tests/y2/test_lbreakouthd_play.py tests/y2/test_lbreakouthd_quit.py tests/y2/test_lbreakouthd_menu.py tests/y2/test_lbreakouthd_start.py tests/y2/test_lbreakouthd_defaults.py`

### L8 Owner plays it (gate G1)
- Kind: owner
- Who: owner
- Needs: L7, L10, S7, S8
- Do: The coordinator runs `uv run mogrix y2 play lbreakouthd` and gives the owner the address and an SSH tunnel command. The owner answers: Can you read it at real size? Can you tell the power-ups apart? Does the paddle feel right? A no becomes a new task, or a move to LBreakout2 as the plan describes.
- Test: `test -s docs/y2/evidence/L8.md`

### L9 ARM bundle
- Kind: check
- Who: sonnet
- Needs: B6, H13
- Do: Build all recipes with `--target arm`, then bundle with the test key. Install the `.run` into a temporary root with the ARM `mogrix-app` under `qemu-arm-static -L /mnt/build/y2/rootfs`. Start the installed ARM game in the pretend player under the same qemu and save one picture. Record sizes and hashes in `docs/y2/evidence/L9.md`.
- Test: `MOGRIX_Y2_KEY=/mnt/build/y2/test-key.pem uv run mogrix y2 bundle lbreakouthd --target arm`

## Lane A: More apps

Existing apps only, usable with the wheel, Select and Back. Nothing here holds up lanes R to W.

### A1 Survey apps to port
- Kind: check
- Who: sonnet
- Needs: L6
- Do: Read only; download sources to `/mnt/build/y2/dl/survey`. Look at the Rockbox plugins, the iPodLinux archive (podzilla2 modules and the SVN mirror), and these: Simon Tatham's Puzzles, CoolReader, MilkyTracker, Kiwix, a podcast client, a Home Assistant remote, an alarm clock. For each, write in `docs/y2/evidence/A1.md`: where the source is and its licence, last change, language and libraries, whether it draws through SDL2 or what would have to be replaced, which buttons it needs and how they map to wheel, Select and Back, whether it needs text entry, network, sound or to run while the screen is off, and what it tests of the platform. Say what was read and what was only claimed by others. For Rockbox, say whether it builds as an ordinary SDL program and list the functions its plugins call. For the alarm clock, say what Reborn and Y2Linux would have to offer, with file and line. End with a shortlist of at most five and the reasons.
- Test: `test -s docs/y2/evidence/A1.md`

### A2 One Rockbox game as a trial
- Kind: check
- Who: coordinator
- Needs: A1, L9
- Do: In a scratch folder, get one Rockbox game that A1 recommends to run in the pretend player with our SDL2, at 480x360, with wheel, Select and Back. Stop after one working day. Write in `docs/y2/evidence/A2.md`: what had to be changed, how much of it the next Rockbox game would share, a picture, and a yes or no on Rockbox as a source of apps. The trial's code is not merged; a yes becomes new `code` tasks.
- Test: `test -s docs/y2/evidence/A2.md`

### A3 Simon Tatham's Puzzles as a trial
- Kind: check
- Who: sonnet
- Needs: A1
- Do: As A2, in a scratch folder: a small SDL2 front end that runs a few of the puzzles in the pretend player at 480x360 with wheel, Select and Back. Try one that needs two directions of movement and one that needs both kinds of click. Write in `docs/y2/evidence/A3.md`: the size of the front end, how each puzzle felt to steer (count the clicks), which puzzles would work and which would not, pictures, and a yes or no. The trial's code is not merged.
- Test: `test -s docs/y2/evidence/A3.md`

**Puzzles (A4 to A7).** One worker at a time. The trial in `/mnt/build/y2/tmp/A3` is read-only and a source of ideas and code: `front/sdlfe.c` is ours. `docs/y2/evidence/A3.md` says what it found. Prefixes, recipes and rules are as in lane L. The puzzles' own files stay unchanged except through `transform.yaml`. Text on the screen is at least as large as Reborn's small text (11 px), and a cell is never under 20 px.

### A4 Puzzles: the program and its chooser
- Kind: code
- Who: sonnet
- Needs: A3
- Files: `targets/y2/puzzles/recipe.yaml`, `targets/y2/puzzles/transform.yaml`, `targets/y2/puzzles/files/*`, `targets/y2/dejavu_fonts/recipe.yaml`, `tests/y2/puzhelpers.py`, `tests/y2/test_puzzles.py`
- Red: `test_chooser_lists_the_seven_games`, `test_wheel_and_select_open_a_game` (each of the seven draws a board of its own), `test_back_opens_the_menu_and_quit_ends_with_0`, `test_wheel_visits_every_cell_once_and_retraces`, `test_held_wheel_moves_up_and_down_without_a_click`, `test_hold_select_is_the_second_click`, `test_flood_can_be_solved_with_wheel_and_select`, `test_a_board_and_its_undo_survive_a_restart`, `test_an_unreadable_save_starts_a_new_game`, `test_close_saves_and_exits_0_everywhere`, `test_nothing_is_drawn_while_hidden`, `test_hiding_with_select_down_is_no_click`.
- Fails with: the front end is a stub that opens its window, draws one colour and exits 0 on CLOSE
- Green: `transform.yaml` holds only `add_files`, which brings our front end into the source; no upstream file changes. Recipe `puzzles`, version "20261129.8291b01", from `https://www.chiark.greenend.org.uk/~sgtatham/puzzles/puzzles-20261129.8291b01.tar.gz`; SHA-256 `6692bd2f089c92a7fa912c5c6de32a595d20eafe422cc130f027c0349192b7e1`; its C files are the trial's. Recipe `dejavu_fonts` 2.37 from the project's own GitHub release; only DejaVuSans-Bold and DejaVuSansMono-Bold go into the app. `licenses` name both licences. App id `puzzles`, name `Puzzles`. Games: Net, Mines, Pattern, Flood, Light Up, Untangle, Same Game, with the controls of A3. Files are found through `MOGRIX_APP_DIR`, saves go to `HOME`, each written to a new file and renamed. Compile with `-D_FILE_OFFSET_BITS=64`. Load no preferences: `new_ui(NULL)` crashes in `mines.c`.
- Test: `uv run mogrix y2 build puzzles --target host && uv run pytest -q tests/y2/test_puzzles.py`

### A5 Puzzles: easy to see
- Kind: code
- Who: sonnet
- Needs: A4
- Files: `targets/y2/puzzles/recipe.yaml`, `targets/y2/puzzles/transform.yaml`, `targets/y2/puzzles/files/*`, `tests/y2/test_puzzles_look.py`
- Red: `test_the_cursor_stands_out` (in every cursor game at every size offered, a frame at least 2 px wide around the cell, with a contrast of at least 3 to 1 to what is beside it, on any colour of cell), `test_the_cursor_leaves_no_trace`, `test_untangle_lines_and_points_are_thick`, `test_the_status_line_is_never_cut_off`, `test_mines_clock_wakes_once_a_second` (and with no clock or animation running it does not wake by itself at all; count its wakeups in `/proc/<pid>/status`), `test_wheel_visits_and_moves_untangle_points`, `test_the_cursor_is_where_it_was_after_a_restart`.
- Fails with: the cursor's frame is 1 px wide or low in contrast
- Green: Draw the frame in our front end from `midend_get_cursor_location`, in two colours so that one always shows. Look at every game at every size.
- Test: `uv run mogrix y2 build puzzles --target host && uv run pytest -q tests/y2/test_puzzles_look.py`

### A6 Puzzles: the other games that work as they are
- Kind: code
- Who: sonnet
- Needs: S9
- Files: `targets/y2/puzzles/recipe.yaml`, `targets/y2/puzzles/transform.yaml`, `targets/y2/puzzles/files/*`, `tests/y2/test_puzzles.py`, `tests/y2/test_puzzles_more.py`
- Red: For each game that A3 marks "works" with no wheel rule of its own: `test_opens_moves_and_acts`, `test_every_cell_can_be_reached`, `test_saves_and_returns`; and `test_the_chooser_scrolls_through_all_games`, `test_each_game_says_what_to_do` (one or two sentences, from the menu, in our words).
- Fails with: the game is not in the chooser
- Green: A game that turns out not to work well with the wheel is left out and named in the report, not forced. In `test_puzzles.py` change only the list of games.
- Test: `uv run mogrix y2 build puzzles --target host && uv run pytest -q tests/y2/test_puzzles.py tests/y2/test_puzzles_look.py tests/y2/test_puzzles_more.py`

### A10 Slant shows its clues under the cursor
- Kind: code
- Who: sonnet
- Needs: A6
- Files: `targets/y2/puzzles/files/sdlfe.c`, `targets/y2/puzzles/transform.yaml`, `tests/y2/test_puzzles_look.py`
- Red: `test_slant_clues_stay_visible_under_the_cursor` (all four corners, at the edge and in the middle), `test_the_cursor_never_covers_a_clue` for the other games whose clues lie on lines or corners
- Fails with: the clue's pixels are gone
- Green: The cursor in Slant is drawn inside its square, or the clues again on top of it, and is still easy to see. Other games keep theirs unless the second test finds one covered.
- Test: `uv run mogrix y2 build puzzles --target host && uv run pytest -q tests/y2/test_puzzles_look.py`

### A7 Puzzles: ARM bundle
- Kind: check
- Who: sonnet
- Needs: A6, A10, L9
- Do: As L9, for `puzzles`. Start every game once under qemu, and look at the pictures. Time the slowest new puzzle of each game at each size offered: CLOSE must be answered within 2 seconds even then. Take out sizes that cannot. Record sizes, hashes and times in `docs/y2/evidence/A7.md`.
- Test: `uv run mogrix y2 build puzzles --target arm && MOGRIX_Y2_KEY=/mnt/build/y2/test-key.pem uv run mogrix y2 bundle puzzles --target arm`

### A11 Two slips that N10 found
- Kind: code
- Who: coordinator
- Needs: A8, S10
- Files: `mogrix/y2/toolchain.py`, `tests/y2/test_sdl_keys.py`
- Red: The 6 tests of `test_toolchain.py` that install a compiler, which A8 broke. In `test_a_wrong_message_is_ignored` the button that means nothing becomes 6, as S10 gave 3 a meaning.
- Fails with: `has no attribute 'private'`
- Green: The stand-in for a recipe in `toolchain.py` says that it is not private.
- Test: `uv run mogrix y2 build sdl2 --target host; uv run pytest -q tests/y2/test_toolchain.py tests/y2/test_sdl_keys.py`

### A12 No size that keeps the owner waiting
- Kind: code
- Who: sonnet
- Needs: A7
- Files: `targets/y2/puzzles/files/sdlfe.c`, `tests/y2/test_puzzles_sizes.py`
- Red: `test_slow_sizes_are_not_offered` (Pearl 10x10 and 12x8, Easy and Tricky; Dominosa order 6 Extreme; Palisade 15x12; Light Up 14x14 hard; Tracks 15x15 Hard), `test_all_other_sizes_are_still_offered`, `test_a_saved_board_of_a_slow_size_still_opens`
- Fails with: the size is in the menu
- Green: A short list in the front end, by game and parameters and not by title or place, with the reason: the worst of 300 boards takes over 2 seconds on a 1.3 GHz Cortex-A7 (`docs/y2/evidence/A7.md`), and CLOSE is not answered meanwhile.
- Test: `uv run mogrix y2 build puzzles --target host && uv run pytest -q tests/y2/test_puzzles_sizes.py`

### A8 Private source archives
- Kind: code
- Who: sonnet
- Needs: N12
- Files: `mogrix/y2/recipe.py`, `mogrix/y2/build.py`, `mogrix/y2/publish.py`, `tests/y2/test_recipe.py`, `tests/y2/test_build.py`, `tests/y2/test_publish.py`
- Red: `test_a_private_source_is_built`, `test_a_private_source_with_the_wrong_hash_is_refused`, `test_a_missing_private_source_says_where_it_belongs`, `test_a_private_source_name_is_plain` (no slash, no `..`), `test_publish_refuses_a_private_source` (of the app, and of a recipe it needs)
- Fails with: `private:` is tried as a web address, and publish takes it
- Green: `source: private:NAME.tar.gz` is read from `$W/private-src/NAME.tar.gz` and never downloaded. The hash is checked as for any other. Publish stops with "NAME is private: its source has to be public first".
- Test: `uv run pytest -q tests/y2/test_recipe.py tests/y2/test_build.py tests/y2/test_publish.py`

### A9 Two Rockbox games
- Kind: code
- Who: sonnet
- Needs: A8, S9
- Files: `targets/y2/rockbox_chopper/recipe.yaml`, `targets/y2/rockbox_invadrox/recipe.yaml`, `tests/y2/test_rockbox.py`
- Red: for each game: `test_opens_and_plays`, `test_back_pauses_and_resumes`, `test_close_saves_the_score`, `test_hidden_pauses_and_draws_nothing`, `test_it_sleeps_in_menus`, `test_the_bundle_installs_and_starts`
- Fails with: there is no recipe
- Green: One recipe per game from `private:y2-rockbox-0.1.0-52411ffa.tar.gz` (another session writes the games; what is wrong in them is reported, not patched). App ids `rockbox-chopper` and `rockbox-invadrox`, names Chopper and Invadrox. Rockblox waits until the owner has said that its controls are fine.
- Test: `cargo +1.99.0 build --manifest-path targets/y2/apphost/Cargo.toml; uv run mogrix y2 build rockbox_chopper --target host; uv run mogrix y2 build rockbox_invadrox --target host; uv run pytest -q tests/y2/test_rockbox.py`

### A13 The newer Rockbox archive
- Kind: code
- Who: sonnet
- Needs: A9, R15
- Files: `targets/y2/rockbox_chopper/recipe.yaml`, `targets/y2/rockbox_invadrox/recipe.yaml`, `tests/y2/test_rockbox.py`, `tests/y2/rbxhelpers.py`
- Red: `test_back_never_leaves_a_menu` (Chopper's first menu; Invadrox's menu after the last ship), `test_a_run_that_is_left_counts` (Chopper closed in play saves a best score that was beaten), `test_the_shot_is_two_wide`
- Fails with: the old archive leaves at Back, forgets the run, and draws a thin shot
- Green: Both recipes take `private:y2-rockbox-0.1.0-80057973.tar.gz`, sha256 `8079014e9d3f17990525fd69229f6660af153119e35923fe599b2e5bc2180a13`. The owner has agreed to this copy and later ones, for private packaging only. Move what any Rockbox game needs into `tests/y2/rbxhelpers.py`. Old tests that relied on the old colours or on Back change with a reason each.
- Test: `cargo +1.99.0 build --manifest-path targets/y2/apphost/Cargo.toml && uv run mogrix y2 build rockbox_chopper --target host && uv run mogrix y2 build rockbox_invadrox --target host && uv run pytest -q tests/y2/test_rockbox.py`

### A14 Rockblox, Bubbles and Jewels
- Kind: code
- Who: sonnet
- Needs: A13
- Files: `targets/y2/rockbox_rockblox/recipe.yaml`, `targets/y2/rockbox_bubbles/recipe.yaml`, `targets/y2/rockbox_jewels/recipe.yaml`, `tests/y2/test_rockbox_more.py`, `tests/y2/rbxhelpers.py`
- Red: for each game: `test_opens_and_plays`, `test_back_pauses_and_resumes`, `test_a_closed_game_goes_on` (close in play, start again, Resume shows the same board), `test_hidden_pauses_and_draws_nothing`, `test_it_sleeps_in_menus`, `test_the_bundle_installs_and_starts`
- Fails with: there is no recipe
- Green: As A13, from the same archive. App ids `rockbox-rockblox`, `rockbox-bubbles`, `rockbox-jewels`, names Rockblox, Bubbles, Jewels. The owner has not yet judged Rockblox's controls. What is wrong in a game is reported, not patched.
- Test: `cargo +1.99.0 build --manifest-path targets/y2/apphost/Cargo.toml; for g in rockblox bubbles jewels; do uv run mogrix y2 build rockbox_$g --target host; done; uv run pytest -q tests/y2/test_rockbox_more.py`

### A15 Sound in the pretend player
- Kind: code
- Who: sonnet
- Needs: N3, S10
- Files: `mogrix/y2/hostsim.py`, `tests/y2/test_hostsim.py`
- Red: `test_an_app_without_sound_gets_no_pipe`, `test_the_pipe_is_as_on_the_player` (descriptor 5, `MOGRIX_SOUND_FD`, 16 KiB, blocks when full), `test_what_the_app_plays_can_be_read`, `test_play_keys_only_with_sound`, `test_sound_after_quiet_is_dropped_until_a_key`, `test_the_pipe_is_closed_at_the_end`
- Fails with: `HostSim` takes no `sound`
- Green: `HostSim(..., sound=True)` follows the contract in lane N. It empties the pipe at the speed of real playback, keeps the samples, and gives them with the time each was read. The Rust host in `targets/y2/apphost` is the authority; read it, do not change it.
- Test: `cargo +1.99.0 build --offline --manifest-path targets/y2/apphost/Cargo.toml --features testkit --bins && uv run pytest -q tests/y2/test_hostsim.py`

### A16 Metronome
- Kind: code
- Who: sonnet
- Needs: A13, A15
- Files: `targets/y2/rockbox_metronome/recipe.yaml`, `tests/y2/test_rockbox_metronome.py`
- Red: `test_the_clicks_are_evenly_spaced` (measured in samples, at two tempos), `test_select_and_play_start_and_stop`, `test_the_wheel_sets_the_tempo_and_it_is_kept`, `test_it_goes_on_while_hidden_and_draws_nothing`, `test_quiet_stops_the_sound`, `test_it_sleeps_when_stopped`, `test_the_bundle_asks_for_sound_and_starts`
- Fails with: there is no recipe
- Green: App id `rockbox-metronome`, name Metronome, `sound: true`, from A13's archive.
- Test: `cargo +1.99.0 build --manifest-path targets/y2/apphost/Cargo.toml; uv run mogrix y2 build rockbox_metronome --target host; uv run pytest -q tests/y2/test_rockbox_metronome.py`

### A17 Spotify
- Kind: code
- Who: sonnet
- Needs: A8, A15
- Files: `targets/y2/spotify/recipe.yaml`, `tests/y2/test_spotify.py`
- Red: `test_it_opens_and_asks_for_the_key`, `test_it_closes_in_time`, `test_hidden_draws_nothing`, `test_the_bundle_asks_for_sound_and_holds_the_pulse_library`, `test_the_bundle_holds_nothing_of_spotify` (no Soloist program, no key), `test_it_builds_for_the_player`
- Fails with: there is no recipe
- Green: From `private:y2-spotify-0.1.0-d7b4fe58.tar.gz`, sha256 `d6b9710dec463638d91632559f201668c945cb7b70d249e78bb299bb63a5ccaf`, whose README gives both build commands. App id `spotify`, name Spotify, `sound: true`. Cargo runs `+1.99.0 --locked --offline`, for ARM with the toolchain of `--target arm`. Every start in a test is without a network (`unshare -rn` or `bwrap --unshare-net`), so that nothing is fetched from Spotify. Never look for a key or a login on this server. A real song is played by the owner only. What is wrong in the app is reported, not patched.
- Test: `cargo +1.99.0 build --manifest-path targets/y2/apphost/Cargo.toml; uv run mogrix y2 build spotify --target host; uv run mogrix y2 build spotify --target arm; uv run pytest -q tests/y2/test_spotify.py`

### A18 Rockbox: scores and shots are kept
- Kind: code
- Who: sonnet
- Needs: A14, A16
- Files: `targets/y2/rockbox_chopper/recipe.yaml`, `targets/y2/rockbox_invadrox/recipe.yaml`, `targets/y2/rockbox_rockblox/recipe.yaml`, `targets/y2/rockbox_bubbles/recipe.yaml`, `targets/y2/rockbox_jewels/recipe.yaml`, `targets/y2/rockbox_metronome/recipe.yaml`, `tests/y2/test_rockbox.py`, `tests/y2/test_rockbox_more.py`, `tests/y2/rbxhelpers.py`
- Red: `test_closing_at_game_over_keeps_the_score` (Rockblox, Bubbles, Jewels, Chopper), `test_a_shot_under_way_is_still_to_be_fired` (Bubbles: close in flight, Resume)
- Fails with: the score or the shot is lost
- Green: All six recipes take `private:y2-rockbox-0.1.0-72097cbb.tar.gz`, sha256 `989f86538c6454c53f2f51e8cbc83b84fc6dde84ce64dafe7ce553077beb7eb7`, with the owner's yes. An old test that relied on an old look changes in the red commit so that it holds for both.
- Test: `cargo +1.99.0 build --manifest-path targets/y2/apphost/Cargo.toml; for g in chopper invadrox rockblox bubbles jewels metronome; do uv run mogrix y2 build rockbox_$g --target host; done; uv run pytest -q tests/y2/test_rockbox.py tests/y2/test_rockbox_more.py tests/y2/test_rockbox_metronome.py`

### A19 Spotify asks for the key first
- Kind: code
- Who: sonnet
- Needs: A17
- Files: `targets/y2/spotify/recipe.yaml`, `tests/y2/test_spotify.py`
- Red: `test_it_asks_for_the_key_before_it_downloads`, `test_it_closes_while_soloist_hangs` (a stand-in whose `--version` never ends, and one that never answers on its port)
- Fails with: it tries the download first, and CLOSE comes too late
- Green: The recipe takes `private:y2-spotify-0.1.0-38c40432.tar.gz`, sha256 `0de67e77e345e402e17657426a850929acefd9ec00527ab2e22e79fe99442b10`, with the owner's yes. The rules of A17 stay: no network in any test, no real key, no Soloist.
- Test: `cargo +1.99.0 build --manifest-path targets/y2/apphost/Cargo.toml; uv run mogrix y2 build spotify --target host; uv run mogrix y2 build spotify --target arm; uv run pytest -q tests/y2/test_spotify.py`

### A20 A changed app has a new version
- Kind: code
- Who: sonnet
- Needs: A18
- Files: `targets/y2/rockbox_chopper/recipe.yaml`, `targets/y2/rockbox_invadrox/recipe.yaml`, `targets/y2/rockbox_rockblox/recipe.yaml`, `targets/y2/rockbox_bubbles/recipe.yaml`, `targets/y2/rockbox_jewels/recipe.yaml`, `targets/y2/rockbox_metronome/recipe.yaml`, `tools/y2/check_versions.py`, `tests/y2/test_check_versions.py`
- Red: `test_same_version_with_another_build_is_refused`, `test_same_file_again_is_fine`, `test_new_version_and_new_app_are_fine`, `test_a_name_it_cannot_read_is_refused`, `test_rockbox_is_newer_than_image_d` (each recipe's version is above 0.1.0)
- Fails with: `NotImplementedError`; the version is 0.1.0
- Green: The Apps screen does not offer a waiting file of the version that is installed, so whoever has Chopper or Invadrox 0.1.0 from image D would never be offered the build that keeps the scores. All six recipes become version 0.1.1; the source archives stay. `tools/y2/check_versions.py OLD_FOLDER NEW_FOLDER` compares the names of the `.run` files (`<id>-<version>-<build>.run`): the same id and version with another build is an error, one line for each, exit 1. Run it before an image folder is sealed.
- Test: `uv run pytest -q tests/y2/test_check_versions.py`

### A21 Spotify takes its key from its own folder
- Kind: code
- Who: sonnet
- Needs: A19, R31, R32
- Files: `targets/y2/spotify/recipe.yaml`, `tests/y2/test_spotify.py`
- Red: `test_the_bundle_names_its_key_file`, `test_it_says_where_the_key_goes`, `test_a_key_in_its_home_is_taken`, `test_a_key_elsewhere_is_not_looked_for`
- Fails with: the bundle names no key file, and the text and the folders are the old version's
- Green: The recipe takes `private:y2-spotify-0.1.0-eb6386bd.tar.gz`, sha256 `74c02a7b7d07112a92629fcd08b2b3c7d9f7ccc2280c86cf9ca22f46d873d3e0`, with the owner's yes of 2026-12-25, and `app.key_file: spotify_soloist_key`. It then reads the key only from its home, where Reborn puts it (R31). This needs an image with R31: older ones refuse the bundle. The rules of A17 stay: no network in any test, no real key, no Soloist.
- Test: `cargo +1.99.0 build --manifest-path targets/y2/apphost/Cargo.toml; uv run mogrix y2 build spotify --target host; uv run mogrix y2 build spotify --target arm; uv run pytest -q tests/y2/test_spotify.py`

### A22 New versions for Spotify and LBreakoutHD
- Kind: code
- Who: sonnet
- Needs: A20, A21
- Files: `targets/y2/spotify/recipe.yaml`, `targets/y2/lbreakouthd/recipe.yaml`, `tests/y2/test_check_versions.py`
- Red: `test_changed_apps_are_newer_than_image_f`
- Fails with: both recipes have the version that image F has
- Green: As A20, for the two apps that change after image F: `spotify` becomes 0.1.1 (A21) and `lbreakouthd` 1.2.4-1 (S11), which the player takes as newer than 1.2.4. The sources stay.
- Test: `uv run pytest -q tests/y2/test_check_versions.py`

## Lane R: Reborn

One worker at a time. Rules go in `targets/y2/reborn/transform.yaml`, and logic goes in new files under `targets/y2/reborn/files/`. Keep each edit to an upstream file under about ten lines, with `expected_count: 1`. Before any Cargo command here run `export PKG_CONFIG_PATH=/mnt/build/y2/prefix/hostlibs/lib/pkgconfig LD_LIBRARY_PATH=/mnt/build/y2/prefix/hostlibs/lib`: with Ubuntu's FFmpeg 6, 48 of Reborn's sound and film tests fail (O4). Always run Reborn's Cargo commands from inside its folder, or Cargo misses the vendored crates. `files/<name>.rs` is added as module `<name>` in the `src/` folder of the crate it belongs to: names starting `core_` go to `crates/reborn-core`, `ui_` to `crates/reborn-ui`, and `app_` to `app/reborn`. Every task must also leave `cargo +1.99.0 check --workspace --all-targets` passing. Reborn's own style rules apply: run `cargo fmt` and `clippy` on the transformed tree. Unmodified Reborn (84d58ab9) already has 14 `cargo fmt` hunks in seven files; add none. Run the whole `architecture_guard` test, not one test of it: it also reads our test files, and forbids file, process and time calls in `reborn-core` and `reborn-ui` that a test may be tempted to use. Run Cargo with `-j 4`.

### R1 Make the transformed tree
- Kind: code
- Who: sonnet
- Needs: E7, O4
- Files: `targets/y2/reborn/pin.yaml`, `mogrix/y2/reborn.py`, `mogrix/y2/cmd_reborn.py`, `targets/y2/reborn/transform.yaml`, `tests/y2/test_reborn_tree.py`
- Red: With a tiny fake upstream repository: `test_exports_the_pinned_commit_only`, `test_wrong_commit_is_refused`, `test_result_is_a_clean_git_repository` (Y2Linux refuses dirty trees), `test_two_runs_have_the_same_tree_hash`, `test_failed_rule_leaves_no_tree`, `test_report_and_diff_are_saved`, `test_only_changed_files_get_a_new_date`.
- Fails with: `NotImplementedError` from the tree stub
- Green: `pin.yaml` holds `commit`, the full Reborn commit id. `uv run mogrix y2 reborn` uses `git archive`, applies the rules, and commits with a fixed date and identity. It writes `$W/reborn-report.json` and `$W/reborn.diff`. Build the tree in a temporary folder, copy it over with `rsync -rlpc --delete --exclude .git`, and only then, in `$W/ours/Y2Reborn`, run `git init` if there is no repository yet, `git add -A -f` and commit. Give the command `--source`, `--dest`, `--rules DIR` (holds `pin.yaml` and `transform.yaml`; default `targets/y2/reborn`) and `--out DIR` (report and diff; default `$W`), which the tests use. Unchanged files then keep their dates, changed ones get the current time, and Cargo rebuilds exactly what changed.
- Test: `uv run pytest -q tests/y2/test_reborn_tree.py`

### R2 Add the host crate
- Kind: code
- Who: sonnet
- Needs: R1, H6, H12
- Files: `targets/y2/reborn/transform.yaml`, `tests/y2/test_reborn_crate.py`
- Red: `test_crate_is_in_the_workspace`: `cargo metadata --locked --offline` on `$W/ours/Y2Reborn` lists `mogrix-apphost`, and `reborn` depends on it. `test_no_new_vendored_crates`, `test_architecture_guard_passes` (run Reborn's own `architecture_guard` test).
- Fails with: `mogrix-apphost` is not in the `cargo metadata` output
- Green: Use `add_files` to copy `targets/y2/apphost` to `crates/mogrix-apphost`, using `exclude` for `Cargo.lock` and `target`. `app/reborn/tests/architecture_guard.rs` forbids device paths and starting programs outside listed places. Only its test `y2_specific_access_stays_behind_the_platform_client` applies to us: skip `crates/mogrix-apphost/` there, with a reason in a comment. Leave its other tests alone. Add the dependency to `app/reborn/Cargo.toml` and both entries to `Cargo.lock`.
- Test: `uv run mogrix y2 reborn && uv run pytest -q tests/y2/test_reborn_crate.py`

### R3 Shared types
- Kind: code
- Who: sonnet
- Needs: R2
- Files: `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/core_mogrix_apps.rs`, `targets/y2/reborn/files/core_mogrix_apps_tests.rs`
- Red: Rust tests: `requests_that_change_apps_are_marked` (`AppsRequest::changes_apps()` is true for Install and Remove only), `restart_after_an_app_opens_home`. The second already passes, because Reborn never saves the screen; it is a guard.
- Fails with: `todo!()` in `AppsRequest::changes_apps`
- Green: In `reborn-core` add `Screen::Apps`, `Screen::AppRunning` and `Effect::Apps(AppsRequest)`. `AppsRequest` has `Refresh`, `Launch(String)`, `Close`, `Install(PathBuf)` and `Remove { id: String, state: bool }`. Then run the workspace check and give every `match` it names a line that does nothing yet, also in `reborn-ui` and `app/reborn`. Two in `crates/reborn-ui/src/screens.rs` must return something: the titles are `"Apps"` and `""`, and the skin keys are `keys!("apps")` and `keys!("app")`.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn-core mogrix_apps`

### R4 Apps on Home
- Kind: code
- Who: sonnet
- Needs: R3
- Files: `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/ui_mogrix_apps.rs`, `targets/y2/reborn/files/ui_mogrix_apps_tests.rs`
- Red: `no_apps_leaves_home_unchanged`, `apps_stands_just_before_settings`, `selecting_it_opens_the_apps_screen`, `leaving_with_the_quick_menu_open`, `leaving_from_another_screen_does_not_move`, `back_never_returns_to_the_dead_app`.
- Fails with: no Apps row on Home
- Green: Add `pub apps: AppsView` to `Ui`, with public fields `list: Vec<AppRow>` (`id`, `name`, `version`), `running: Option<String>` (the name) and `has_frame: bool`. `Ui::go` and `Ui::back` are private to the crate, so also add `pub fn show_app(&mut self, m: &mut AppModel, name: &str)`, which opens `Screen::AppRunning`, and `pub fn leave_app(&mut self, m: &mut AppModel, message: Option<&str>)`, which returns to Apps and shows the message as a toast. `show_app` sets `has_frame = false`. `leave_app` clears `running` and `has_frame`; if the screen is `AppRunning` it closes any modal and then goes back, so that `AppRunning` never stays in the history; on any other screen it only shows the message. Do not change `home_rows`, which an upstream test checks. Add `pub(crate) fn with_apps(rows, has_apps)` in `ui_mogrix_apps.rs` and use it where `home_rows` is called (`grep -rn "home_rows(" crates/reborn-ui/src`). `keep_home_focus` has no `ui`: pass it `!self.apps.list.is_empty()` and change its one caller. The places: `pages.rs` calls it once and `navigation.rs` twice (to keep the selected row), and all three must agree. Leave `HOME_PLACES` alone. Map the key `apps` beside `"videos" => Screen::Videos`.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn-ui mogrix_apps`

### R5 The Apps screen
- Kind: code
- Who: sonnet
- Needs: R4
- Files: `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/ui_mogrix_apps.rs`, `targets/y2/reborn/files/ui_mogrix_apps_list_tests.rs`
- Red: `lists_name_and_version`, `select_asks_to_launch_that_app`, `back_returns_home`, `long_names_fit`, `works_with_a_skin` (with a skin loaded, the app names are in the drawn quads), `no_apps_left_shows_a_line` (after the last one is removed), `an_app_called_radio_launches`, `entering_home_or_apps_asks_for_a_refresh` (an app installed over SSH must show up without a restart), `a_covered_app_leaves_no_way_back` (`show_app`, then another screen opened with `Ui::go`, then `leave_app`: the screen stays, and Back then skips the ended app and reaches Apps).
- Fails with: the Apps screen has no rows
- Green: Follow how `Screen::Videos` is handled in `rows.rs`, `screens.rs`, `selects.rs` and `navigation.rs`. Reuse the normal list view. Row keys are `app:<id>`, handled before `route(key)`, or an app called `radio` would open the radio. `ui.apps.refresh_wanted` is set whenever the screen changes to Home or Apps: compare the screen before and after in `model_action`. No effect is returned for it, because upstream tests check those; R10 takes the flag. In `leave_app` also take every `AppRunning` entry out of `navigation.history` and the matching ones out of `navigation.stack`; R4's tests stay as they are.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn-ui mogrix_apps`

### R6 Draw a running app
- Kind: code
- Who: sonnet
- Needs: R5
- Files: `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/ui_mogrix_apps.rs`, `targets/y2/reborn/files/ui_mogrix_apps_draw_tests.rs`
- Red: `frame_is_one_full_screen_video_quad`, `starting_is_shown_before_the_first_frame`, `no_status_bar_over_the_app`, `skins_do_not_change_it`, `quick_menu_is_drawn_on_top`, `alert_toast_and_battery_banner_are_drawn_on_top`, `nothing_is_drawn_with_the_screen_off`, `no_slide_into_or_out_of_the_app` (with `ui_motion = true`; it is off in `Ui::default`).
- Fails with: no `Tex::Video` quad is drawn
- Green: Draw `Tex::Video` at 0, 0, 480, 360 when `ui.apps.has_frame`. `screens::draw` hands over to `skinned()` in its first lines: branch before that, but keep the black picture for `screen_off` and the update screen first. After the video quad call the normal `overlays`, or a dialog would take the buttons unseen. The screen change must not slide in or out of `AppRunning`: see `slide_screens` in `drawing.rs`. Do not set `ui.video`: the film code clears it on every pass.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn-ui mogrix_apps`

### R7 Close App in the Quick Menu
- Kind: code
- Who: sonnet
- Needs: R6
- Files: `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/ui_mogrix_apps.rs`, `targets/y2/reborn/files/ui_mogrix_apps_quick_tests.rs`
- Red: `no_app_leaves_the_quick_menu_unchanged`, `close_app_is_first_and_selected`, `select_asks_to_close_and_shuts_the_menu`, `settings_shortcuts_are_off_while_an_app_runs`, `every_tile_fits_on_screen`, `no_two_tiles_overlap` (both with an app running, with and without the Buttons tile), `tiles_without_an_app_are_where_they_were`, `close_app_is_not_drawn_as_power_off`, `labels_stay_inside_their_tiles`.
- Fails with: no Close App row
- Green: Use the three functions in `crates/reborn-ui/src/quick_menu.rs`: `power_held`, `quick_menu_rows` and `quick_menu_action`. Also give the row its own place in `tile()` in `views_quick.rs`, which puts unknown keys on top of Power Off. Make `tile` `pub(crate)` for the tests and give it the keys of the bottom row in order instead of `four: bool`: Close App comes first there, and three to five tiles share the width evenly. `action_tile` draws unknown keys with the red Power icon: give `quick:close_app` its own icon in the normal colour, and fit each label to the tile's width less 8. Without an app the places must be exactly as before.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn-ui mogrix_apps`

### R8 Decide where each button goes
- Kind: code
- Who: sonnet
- Needs: R7
- Files: `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/app_input.rs`, `targets/y2/reborn/files/app_input_tests.rs`
- Red: `wheel_goes_to_the_app`, `select_goes_down_and_up`, `short_back_is_sent_on_release`, `held_back_closes_and_sends_no_key`, `held_power_opens_the_quick_menu`, `short_power_goes_to_reborn`, `media_buttons_control_the_music`, `volume_goes_to_reborn`, `any_open_dialog_sends_nothing`, `select_held_when_a_dialog_opens_is_released`, `screen_off_sends_nothing`, `launch_press_does_not_reach_the_app`, `held_next_seeks`, `wheel_and_select_reach_an_open_dialog`, `release_after_close_does_nothing`, `unseen_release_is_ignored`, `select_held_into_a_dialog_does_not_select`, `a_fast_turn_is_not_accelerated`.
- Fails with: `todo!()` in `AppInput::route`
- Green: `AppInput::route(&mut self, NormalizedInput, dialog_open, screen_off) -> Vec<Routed>`. It has no side effects but remembers which buttons are down. `Routed` is `Key(Key, bool)`, `Wheel(i32)`, `Music(Effect)`, `CloseApp` or `Reborn`. Also `blocked(&mut self) -> Vec<Routed>`, called on every pass while a dialog is open or the screen is off, which releases what the app still holds. With a dialog open or the screen off everything but the media buttons is `Reborn`, so that dialogs work and Reborn's screen-off layout decides what wakes the player. A button that went down to `AppInput` stays its own until Release or Cancel: it returns nothing for it, even after the app has ended or a dialog has opened, or Reborn's router would take the release for a press. A Repeat, LongPress or Release whose Press it did not see goes to `Reborn`, never to the app. `owns(input) -> bool` says whose a button is. `reset()` releases everything; it is used where `input_resume` resets `action_router`. Music acts on release; Previous and Next held seek, as elsewhere in Reborn. A wheel record is one click, +1 or -1: its `steps` is Reborn's speeding up of long lists, and the games are tuned for one step a click. Confirm in `input.rs` that a record is one click of the wheel; if it can hold more, pass on the number before speeding up. Custom button layouts do not apply while an app runs.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_input`

### R9 Manage the running app
- Kind: code
- Who: sonnet
- Needs: R8
- Files: `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/ui_mogrix_apps.rs`, `targets/y2/reborn/files/app_manager.rs`, `targets/y2/reborn/files/app_manager_tests.rs`
- Red: With `mogrix-testapp` and no graphics: `launch_shows_the_running_screen`, `exit_returns_to_apps`, `crash_returns_to_apps_with_a_message`, `freeze_then_close_returns`, `second_launch_is_refused`, `unknown_app_is_a_message`, `screen_off_hides_and_on_shows`, `five_idle_minutes_close_it`, `leaving_the_running_screen_closes_the_app` (a Bluetooth remote or `rebornctl` can open Home by itself), `frame_asks_for_a_redraw`, `state_folder_is_reachable_under_umask_077`, `messages_are_as_written`.
- Fails with: `todo!()` in `AppManager`
- Green: The tests find `mogrix-testapp` two folders above their own program (`current_exe`). A test app's `exec` is a small shell script (first line `#!/bin/sh`, mode 755) that starts `mogrix-testapp` with the mode. `AppManager::new(root, user)` owns the `Session`: the root is `/data/apps` on the player and a temporary folder in tests. It fills `SpawnSpec` like this: `program` and `app_dir` from `catalog::installed`, no `args`, `state_dir` is `<root>/state/<id>` (create it if missing; Reborn runs with umask 077, so set the modes: `<root>` and `<root>/state` 0755, `<root>/state/<id>` 0700 and owned by the app's user), `log` is `app.log` in it, `user` is `Some(fsys::app_user())` and `max_processes` is `Some(32)` on the player, and both are `None` in tests and headless. Messages: none for `Exited(0)` or `CloseTimeout`; `<name> did not start` for `NoHello` or a failed start; `<name> stopped unexpectedly` for all else; `Another app is still closing` for a second launch; `That app is not installed` for an unknown id. It returns simple changes for the caller to apply, and does not touch playback.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 build --target-dir /mnt/build/y2/target-reborn --locked --offline -p mogrix-apphost --bins && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_manager`

### R10 Show the app from the main loop
- Kind: code
- Who: sonnet
- Needs: R9
- Files: `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/ui_mogrix_apps.rs`, `targets/y2/reborn/files/app_manager.rs`, `targets/y2/reborn/files/app_loop_tests.rs`, `targets/y2/reborn/files/app_manager_tests.rs`
- Red: `apps_effect_reaches_the_manager`, `upload_happens_only_for_a_new_frame`, `upload_failure_closes_the_app`, `picture_returns_after_graphics_are_recreated`, `app_socket_wakes_the_loop`, `installed_apps_show_after_start`, `apps_effect_works_while_audio_is_starting`, `a_dialog_hides_the_app`, `frames_are_paced`, `nothing_is_uploaded_with_the_screen_off`, `the_refresh_flag_is_taken_once`, `a_launch_shows_the_app_screen`, `a_failed_launch_stays_on_apps_and_says_why`, `no_app_means_no_extra_wakeups` (the loop interval is unchanged; it passes at red), and `hooks_are_applied`: each hook call is in the transformed `main_loop.rs` and `effects.rs`, or all the others could pass with nothing connected. Test through small functions the hooks call.
- Fails with: the hook functions are stubs that do nothing
- Green: R9 left `AppManager` with `launch`, `close`, `tick`, `frame` and `apply`. Remove its `allow(dead_code)`. Add `dialog_open` to `tick`, and the socket (`Session::fd`). Create it with the root `/data/apps` and `fsys::app_user()` on the player, no user when headless, with the path where the architecture guard allows it. Call `launch` on the main loop's own thread, as the app dies with the thread that started it, and `apply` its `Started` before the next `tick`, which otherwise closes the app. Write why an app did not start, and every end other than `Exited(0)`, to Reborn's own log: the message on the screen does not say. Ask for `Refresh` once at startup, and again after `leave_app` (R5 sets `refresh_wanted` only for the owner's own steps). A launch only returns `Effect::Apps(Launch)`: the manager calls `show_app` once the app has started, and shows the reason as a toast if it could not. Hooks: a `Runtime` field; one arm in `effect_inner`, and `Effect::Apps(_)` in the list in `run_effect` that goes straight there, or a launch is refused while audio starts; a tick before `self.render(rt)`, which also uploads; and the app socket added to the second `wait_with`. Upload with `Renderer::video(&rgba, 480, 360)`, given to the hook as a closure, since tests have no `Renderer`. `recreate_graphics` in `runtime/sleep.rs` loses the texture: upload the session's frame again after it. When the app ends, call `Renderer::forget_video` the same way. Leave `ui.video.width` at 0, or `app/reborn/src/video.rs` takes the texture for a film; a film player that is still stopping also clears it once, so upload the frame again if that happens. Never upload while `screen_off`; upload the newest frame on waking, and close the app for a failed upload only with the screen on. The tick takes `ui.apps.refresh_wanted`. It sends VISIBLE 0 while a dialog is open and VISIBLE 1 after it, where `dialog_open` is `navigation.modal.is_some() || ui.alert.is_some() || ui.pairing.is_some() || ui.keyboard.is_some()`. Nothing else paces the app, so take frames at most once in 34 ms: within 34 ms of the last one leave the app's socket out of `wait_with` and shorten the wait to the rest.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 build --target-dir /mnt/build/y2/target-reborn --locked --offline -p mogrix-apphost --bins && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_`

### R13 Buttons for the running app
- Kind: code
- Who: sonnet
- Needs: R10
- Files: `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/app_manager.rs`, `targets/y2/reborn/files/app_input.rs`, `targets/y2/reborn/files/app_buttons_tests.rs`, `targets/y2/reborn/files/app_manager_tests.rs`
- Red: `input_goes_through_app_input_only_while_an_app_runs`, `release_after_the_app_ended_does_not_reach_reborn`, `app_input_counts_as_activity`, `app_input_asks_for_full_speed`, `a_held_select_is_released_when_a_dialog_opens`, `a_held_select_is_released_when_the_screen_goes_off`, `input_hooks_are_applied` (each hook call is in the transformed files).
- Fails with: the hook functions are stubs that do nothing
- Green: In `app_manager_tests.rs` change only which helpers can be shared: every test that starts an app must take its one start lock. `app_manager::dialog_open` is ready to use. Hook in `input()` in `main_loop.rs`, before `action_router.route`: go through `AppInput` while the screen is `AppRunning` or `AppInput` owns the button. There also update `last_activity` and call `interaction_hints.interactive()`, as the normal path does. Add key and wheel sending to `AppManager` (`Session::send_key`, `send_wheel`). Remove R8's `allow(dead_code)` over `mod app_input;`. Call `AppInput::reset()` where `input_resume` resets `action_router`, and send the app the releases it returns. What `blocked()` returns goes out before VISIBLE 0. `owns()` is false for every new press, so ask it only for what follows one. On every pass while `dialog_open` or `screen_off`, also call `AppInput::blocked()` and send the app what it returns, or a held Select stays down in the app. `dialog_open` is as in R10.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 build --target-dir /mnt/build/y2/target-reborn --locked --offline -p mogrix-apphost --bins && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_`

### R14 Sleep and shutdown for the running app
- Kind: code
- Who: sonnet
- Needs: R13
- Files: `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/app_manager.rs`, `targets/y2/reborn/files/app_life_tests.rs`, `targets/y2/reborn/files/app_manager_tests.rs`
- Red: `dark_loop_is_not_used_while_an_app_runs`, `screen_off_tells_the_app`, `app_is_told_hidden_before_sleep_is_acknowledged`, `suspend_does_not_lose_the_app` (a guard), `power_off_sends_close_and_waits_at_most_2_seconds`, `a_stop_without_power_off_waits_at_most_half_a_second`, `shutdown_kills_an_app_that_does_not_close`, `life_hooks_are_applied` (each hook call is in the transformed files).
- Fails with: the hook functions are stubs that do nothing
- Green: In `app_manager_tests.rs` change only which helpers can be shared. `dark_and_quiet()` in `runtime/idle.rs` is false while a session exists, or the end of an app and its time limits would be noticed up to 5 seconds late. Call `set_visible(false)` inside `prepare_sleep`, before it returns, because its answer goes out before the next tick. At the start of `shut_down` send CLOSE, then go on with `rt.checkpoint()` and the database while the app closes, and keep polling. Wait in all at most 2 seconds with a shutdown intent (Power Off, Restart, empty battery), and at most 0.5 seconds without one (SIGTERM): the supervisor kills Reborn about 2 seconds after SIGTERM. Then drop the session. Dropping it at once would kill the app, and the game would lose its score.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 build --target-dir /mnt/build/y2/target-reborn --locked --offline -p mogrix-apphost --bins && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_`

### R11 Nothing upstream broke
- Kind: check
- Who: sonnet
- Needs: R14
- Do: On `$W/ours/Y2Reborn` run the test command, `cargo +1.99.0 test -p mogrix-apphost --features testkit` (without the feature its larger tests silently do not run), `cargo +1.99.0 fmt --all -- --check` (it fails on upstream's own 14 hunks in 7 files; there must be no others) and `cargo +1.99.0 clippy --workspace --all-targets --locked --offline -- -D warnings`. Every test that passed in O4 must pass, unchanged. Make pictures of Home, Apps, a running app and the Quick Menu with `reborn-preview` or an added preview, and look at them. Save results to `docs/y2/evidence/R11.md`.
- Test: `cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --workspace --locked --offline`

### R12 Build it for the player
- Kind: check
- Who: sonnet
- Needs: R11, O5
- Do: Y2Linux always builds the `Y2Reborn` folder beside it and its build script ignores `Y2_REBORN_SOURCE`, but `reborn.mk` and `ffmpeg9.py` obey it, so make sure it is unset. So clone the branch `y2-tools` of `$W/src/Y2Linux` to `$W/image/Y2Linux`, move `.cache` there, make the transformed Reborn beside it with `uv run mogrix y2 reborn --dest $W/image/Y2Reborn --out $W/image/report`, check that its tree is the one in `R11.md`, and run `python3 tools/production/build.py --output out/y2-build --public` there. Not in `$W/ours`: other workers rewrite that Reborn during the build. This is a full build. Afterwards use `--resume buildroot`. Confirm the new `/usr/bin/reborn` contains the texts `Close App` (R7) and `Another app is still closing` (R9). Record hashes, sizes and the build report in `docs/y2/evidence/R12.md`.
- Test: `grep -q 'Another app is still closing' /mnt/build/y2/image/Y2Linux/out/y2-build/buildroot/target/usr/bin/reborn && test -s docs/y2/evidence/R12.md`

### R15 Image D: apps on the sleep image
- Kind: check
- Who: sonnet
- Needs: R12, D3, D6, N6, A6, A7, A10, A12, L10
- Do: The owner agreed on 2026-12-24 to a fourth image for Friday the 25th: image C (Y2Linux e4408f24, Reborn 493822ce) with our Reborn. Change the `ALLOWED` rule as F5 says if that commit needs it, in this build's copy of the rules only: `pin.yaml` moves after the power comparison. Build in `$W/image` in place of the R12 build, which is ours; never write in `power-images` or `friday-kit`, whose files are shared. Repeat the R11 and R12 checks. The image holds the public half of the app key that signs the bundles. Bundle LBreakoutHD and Puzzles for ARM, and the Rockbox games if A9 is closed; no app with sound. Its preserve-data scatter must write only BOOTIMG and ANDROID. Put the image, the bundles and short steps for the owner, among them how to go back to C, in the new folder `$W/friday-apps`. Before that, prove the way back: the session schema (3) and the library schema (1) must be those of C, our files stay in `/data/apps` and `/data/mogrix*`, and C's Reborn, run headless on a copy of a data folder that D's Reborn has used, still shows its library, settings and queue. The owner flashes it, after L8 and after A, B and C are measured. No battery figure of D is compared with theirs. Record everything in `docs/y2/evidence/R15.md`.
- Test: `test -s docs/y2/evidence/R15.md && cd /mnt/build/y2/friday-apps && sha256sum --quiet -c SHA256SUMS`

### R16 Follow the owner's merged Reborn
- Kind: check
- Who: sonnet
- Needs: R15, N10
- Do: The owner merged pull requests 6 to 13 of their fork; its main is 6b8e9371. `$W/src/Y2Reborn` has it as branch `fork-main`; the fork is only read, and nothing goes back to it. Point `targets/y2/reborn/pin.yaml` at the full id. Images A, B and C are built and keep their Reborn, so the power comparison is not touched. Start from `docs/y2/evidence/R15-rules.diff`. A rule that no longer matches must fail the build; never loosen its count. Read by hand every upstream change in a file that a rule touches, and those in playback, sleep, the queue, transport and the main loop, against what our hooks assume. Then the checks of N10, and plain 6b8e9371 for comparison if anything fails. Compare the session and library schema numbers with those of 493822ce. Save to `docs/y2/evidence/R16.md`.
- Test: `test -s docs/y2/evidence/R16.md && grep -q 6b8e9371 targets/y2/reborn/pin.yaml`

### R18 Reborn 84d58ab9
- Kind: check
- Who: coordinator
- Needs: R16, N14
- Do: The owner merged pull request 14 (84d58ab9) on 2026-12-24, before image E was sealed. Move `pin.yaml` to it as in R16: read upstream's changes against our hooks, above all the new way a song that cannot be played is passed over, then run the checks of N10. If anything of ours fails and is not repaired at once, image E stays on 6b8e9371. Save to `docs/y2/evidence/R18.md`.
- Test: `test -s docs/y2/evidence/R18.md && grep -q 84d58ab9 targets/y2/reborn/pin.yaml`

### R17 Image E: all apps, with sound
- Kind: check
- Who: sonnet
- Needs: R16, N14, N15, R18, A18, A19, A20
- Do: As R15, but from the real rules, so with N8 and N9, on Y2Linux e4408f24 with the local commit 2d5a4979. ARM bundles of all apps: LBreakoutHD, Puzzles, the five Rockbox games, Metronome and Spotify. Run each from its installed bundle in the emulator, without a network. Prove the way back to C, and the update from D with saved scores. Put it in the new folder `$W/friday-apps-e`, built like `friday-apps`, which stays as it is until the owner has the new one. Record everything in `docs/y2/evidence/R17.md`.
- Test: `test -s docs/y2/evidence/R17.md && cd /mnt/build/y2/friday-apps-e && sha256sum --quiet -c SHA256SUMS`

### R19 Reborn f69cb4d2
- Kind: check
- Who: coordinator
- Needs: R17
- Do: For the image after E; image E keeps 84d58ab9. The owner merged pull requests 15 to 23 (f69cb4d2). It holds our N15 as pull request 22: drop those rules and the copy of its tests that Reborn now has, keep our app tests. Move `pin.yaml` as in R16 and R18: read upstream's changes in the files that our rules change (at 928207cb 17 files, above all `main_loop.rs`, `effects.rs`, `media.c`, `native.rs`, `screens.rs`, `skin/mod.rs`), compare the schemas with image E's, then run the checks of N10. Save to `docs/y2/evidence/R19.md`.
- Test: `test -s docs/y2/evidence/R19.md && grep -q f69cb4d2 targets/y2/reborn/pin.yaml`

### R20 Image F: newer Reborn and Y2Linux
- Kind: check
- Who: sonnet
- Needs: R19
- Do: Build image F as in R17 from Reborn f69cb4d2 with our rules and Y2Linux 09c68e40 (its pull request 11 mends the test list that b4cb76c7 broke) plus three commits that E has and this main lacks: the current Alpine build tools (c8a6d28f), image C's sleep fix (e4408f24, the owner's branch `sleep-settle-9yj`) and ours for the apps (2d5a4979); stacked as e88c9aff. Reborn and Y2Linux are taken together: this Y2Linux allows slow update downloads more time, and only this Reborn waits that long. Read what changed in Y2Linux since 2d5a4979 first. Repeat the checks of R17: the apps open, scores survive the update from E, and C can be put back. Images A to E and their folders stay as they are. Nothing is flashed. Save to `docs/y2/evidence/R20.md`.
- Test: `test -s docs/y2/evidence/R20.md`

### R21 Reborn with parties
- Kind: check
- Who: coordinator
- Needs: R20
- Do: Reborn's pull request 24 (582b931d) keeps one list of reasons to stay awake and of parties asked before sleep (`crates/reborn-platform/src/party.rs`). In it any need of a party makes Power refuse sleep, also a headset pause; the leading session mends that (y2r-r71). Move `pin.yaml` to the merge of that fix, not before. Change our rules only where the lines they match are gone, so that all app tests pass as before; R22 does the rest. Run the checks of N10. Not for image F. Save to `docs/y2/evidence/R21.md`.
- Test: `test -s docs/y2/evidence/R21.md && ! grep -q f69cb4d2 targets/y2/reborn/pin.yaml`

### R22 Apps as a party
- Kind: code
- Who: sonnet
- Needs: R21
- Files: `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/app_party.rs`, `targets/y2/reborn/files/app_party_tests.rs`, `targets/y2/reborn/files/app_manager.rs`, `targets/y2/reborn/files/app_installer.rs`, `targets/y2/reborn/files/app_sound.rs`, `targets/y2/reborn/files/app_sound_awake_tests.rs`
- Red: `an_install_keeps_the_player_awake`, `a_removal_keeps_the_player_awake`, `an_install_refuses_an_asked_sleep`, `sleep_comes_after_an_install`, `a_heard_app_is_a_party_that_wants_wifi`, `sleep_comes_after_an_app_falls_silent`
- Fails with: no party has a need or can be heard
- Green: one party for our apps in `rt.parties`: Playing with `keep_wifi` while an app can be heard, Busy while an app is installed or removed. It shares the state with `rt.apps` and never copies it in a pass. `begin` does nothing and `poll` says Ready: releasing the sound and closing at shutdown stay our own rules until Reborn has one owner of the output. Drop the N8 rules that `rt.audible()` and the needs replace; change the hook text in `hooks_are_applied` only if its line changes. The two `sleep_comes_after` tests go through the needs and the timers of a dark, quiet loop, first held awake, then not. Every other app test stays as it is and passes.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 build --target-dir /mnt/build/y2/target-reborn --locked --offline -p mogrix-apphost --bins && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_`

### R23 Reborn with tag helpers
- Kind: check
- Who: coordinator
- Needs: R22
- Do: Reborn's pull requests 26 and 27 (5f2aad6a) read music tags in helper processes, which are the player's own program started again, and mend a test. Move `pin.yaml` there. Upstream's `ALLOWED` list is now 13 long, ours 14. Check that a helper cannot be mistaken for an app or hold an app's files, and that the rule for `main.rs` still applies. Run the checks of N10. Not for image F. Save to `docs/y2/evidence/R23.md`.
- Test: `test -s docs/y2/evidence/R23.md && grep -q 5f2aad6a targets/y2/reborn/pin.yaml`

### R24 Reborn that starts before the radios
- Kind: check
- Who: coordinator
- Needs: R23
- Do: Only when the owner has merged Reborn's pull requests 28 (core limit) and 29 (early start) and the branch `shuffle-test-time`. Move `pin.yaml` to that merge. In `files/app_sound_output_tests.rs`, `a_lost_bluetooth_peer_sends_quiet` pretends an old Play; the wait now also counts from when Bluetooth is up, so set `lost.radio = Some(long_ago);` after the line that replaces `lost.play`. Tried on 2026-12-24 on the three branches together: every test passed. Run the checks of N10. An image with Y2Linux's pull request 14 needs this Reborn too. Not for image F. Save to `docs/y2/evidence/R24.md`.
- Test: `test -s docs/y2/evidence/R24.md && grep -q 'lost.radio' targets/y2/reborn/files/app_sound_output_tests.rs`

### R25 Reborn with one owner of the sound
- Kind: check
- Who: coordinator
- Needs: R24
- Do: Only when the owner has merged Reborn's pull requests 31 (device layer) and 32 (one owner of the sound output). Move `pin.yaml` to that merge. Our own sound hooks stay beside Reborn's `Guest`, which no app uses yet. Give four rules new lines to match (loud listening, the sleep timer, a switch of output, the parties), drop the one in `observations` (`rt.audible()` asks our party), and rename our `music_goes_on`, a name that Reborn now has. Run the checks of N10. Not for image F. Save to `docs/y2/evidence/R25.md`.
- Test: `test -s docs/y2/evidence/R25.md && grep -q 6189cc4c targets/y2/reborn/pin.yaml`

### R26 App sound as Reborn's guest
- Kind: code
- Who: sonnet
- Needs: R25
- Files: `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/app_guest.rs`, `targets/y2/reborn/files/app_guest_tests.rs`, `targets/y2/reborn/files/app_manager.rs`, `targets/y2/reborn/files/app_party.rs`, `targets/y2/reborn/files/app_party_tests.rs`, `targets/y2/reborn/files/app_sound.rs`, `targets/y2/reborn/files/app_sound_life_tests.rs`, `targets/y2/reborn/files/app_sound_output_tests.rs`, `targets/y2/reborn/files/app_sound_awake_tests.rs`, `targets/y2/reborn/files/app_buttons_tests.rs`
- Red: `an_app_with_sound_is_the_guest`, `an_app_without_sound_is_no_guest`, `an_app_starts_only_once_it_is_admitted`, `an_app_that_does_not_start_leaves`, `an_app_that_ends_leaves_once`, `an_app_closed_before_it_is_admitted_never_starts`, `reborn_alone_guards_the_output`
- Fails with: no app enters `rt.sound`, and our own hooks still guard the output
- Green: an app that has sound asks for it with `rt.sound.enter` and starts its process in the pass after `admitted(Ok)`. It calls `leave` exactly once for each `enter`: `leave(false)` after an idle close, else `leave(true)`. The guest shares its state with `rt.apps` and never calls into `rt.sound`. Then drop our rules that Reborn's owner replaces: the refusal in `load`, the wheel click, the jack, the lost peer, the switch, the sleep timer, loud listening, the headset hold, and both releases before sleep; with them our own `Interrupted`, `Route` and `chosen`. Ours stay: the media buttons that `run_effect` drops, Power on the app's screen, the buttons, the equaliser, `offered`, the fade, `keep_wifi` in our party. What an app test asserts stays as it is; only its helpers may wait for the start. What the interface lacks goes to the coordinator, not around it in our rules.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 build --target-dir /mnt/build/y2/target-reborn --locked --offline -p mogrix-apphost --bins && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_`

### R27 What waits for headphones is kept
- Kind: code
- Who: sonnet
- Needs: R26
- Files: `targets/y2/reborn/files/app_guest.rs`, `targets/y2/reborn/files/app_sound.rs`, `targets/y2/reborn/files/app_guest_tests.rs`, `targets/y2/reborn/files/app_sound_output_tests.rs`
- Red: `what_waited_for_lost_headphones_is_heard_from_its_start`
- Fails with: the start of what the app wrote while it waited is missing
- Green: `output_changed` leaves alone an app that has nothing open and only something waiting. The red commit also has four tests for what R26 does and no test saw. They pass there; each is shown to fail with its code broken by hand: the owner ends the wait for headphones and nothing begins out loud; no start if a sleep is prepared after the app was admitted; QUIET reaches the app in `prepare_sleep`, without another pass; QUIET comes before the next key.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 build --target-dir /mnt/build/y2/target-reborn --locked --offline -p mogrix-apphost --bins && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_`

### R28 Reborn ends the wait for headphones
- Kind: check
- Who: coordinator
- Needs: R27
- Do: Only when the owner has merged Reborn's pull requests 33 to 38. Move `pin.yaml` to that merge. Pull request 38 ends a guest's wait for lost headphones by itself, so drop the rule for `stop_and_wait_with_timeout` and our own `sound.quiet(HeadphonesLost)` with `quieted()`. Add two tests of it: a plug ends the wait and the old wait silences nothing later; Bluetooth switched off by control ends it silently. Run the checks of N10. Not for image F. Save to `docs/y2/evidence/R28.md`.
- Test: `test -s docs/y2/evidence/R28.md && grep -q acf3b7bb targets/y2/reborn/pin.yaml`

### R29 Apps copied over USB are found
- Kind: code
- Who: coordinator
- Needs: R28
- Files: `targets/y2/apphost/src/inbox.rs`, `targets/y2/apphost/tests/inbox.rs`
- Red: `looks_where_usb_copies_go`
- Fails with: `STORAGE` names `/media/internal`, one folder above what USB shows
- Green: found on the owner's player with image F on 2026-12-25: the menu Apps never came. Over USB "Internal Storage" is `/media/internal/music` (Y2Linux `platform/crates/y2-platform/src/commands/service/usb.rs`, and `INTERNAL_INBOX` in `radiofw.rs` for the Firmware folder). `STORAGE` is `/media/internal/music` and `/media/sd`.
- Test: `cd targets/y2/apphost && cargo +1.99.0 test --target-dir /mnt/build/y2/target-apphost --locked --offline --features testkit --test inbox`

### R33 Reborn with a sleep page
- Kind: check
- Who: sonnet
- Needs: R31
- Do: Move `pin.yaml` to Reborn 51cf1992 (its pull requests 39 and 40: Battery > Sleep says what keeps the player awake, and the log tells of playback that is on but does not move). Change our rules only where the lines they match are gone. Look at whether an app that runs, asks to be let in, or holds the sound is named rightly by the new page and starts no false line in the log; add a test of ours for what is not covered. Run the checks of N10. Save to `docs/y2/evidence/R33.md`.
- Test: `test -s docs/y2/evidence/R33.md && grep -q 51cf1992 targets/y2/reborn/pin.yaml`

### R34 Image G: Spotify finds its key and its server
- Kind: check
- Who: sonnet
- Needs: R33, A21, A22, S11
- Do: Build image G as in R20 from Reborn 51cf1992 with our rules and Y2Linux main 72a01ca0 plus those of F's own commits that this main still lacks. New since F: name lookup for apps (its pull request 23), the player starts before the radios (14), no upstream updates (18), and more (15 to 17, 19, 20). Leave out its pull request 22. Bundle Spotify 0.1.1 and LBreakoutHD 1.2.4-1 anew; the other apps are F's own files. `tools/y2/check_versions.py` passes between F's folder and G's. In the image: uid 990 can reach the file that `/etc/resolv.conf` names, the apps open, a key in Internal Storage arrives in Spotify's home, and F can be put back. No real key and no network for Spotify. Images A to F and their folders stay as they are. The flashing tool rewrites its own `option.ini`: `y2apps check` must not call the kit bad for that. Its steps say that apps go to the folder `Apps` in Internal Storage. Nothing is flashed. Save to `docs/y2/evidence/R34.md`.
- Test: `test -s docs/y2/evidence/R34.md`

### R35 Files to install come first
- Kind: code
- Who: sonnet
- Needs: R33, D6
- Files: `targets/y2/reborn/files/ui_mogrix_apps.rs`, `targets/y2/reborn/files/ui_mogrix_apps_install_tests.rs`, `targets/y2/reborn/files/ui_mogrix_apps_draw_tests.rs`, `targets/y2/reborn/files/app_journey_tests.rs`
- Red: `files_to_install_come_before_the_apps` (nine apps, one update and one new file: both files are the first two rows, then the apps in their old order) and `the_marked_row_stays_marked_when_a_file_appears` (an app is marked, a file is found: the same app is still marked, and Select starts that app). Old tests that hold the old order change here too
- Fails with: the rows of the files are last
- Green: `page` puts the rows of `offered()` before those of the installed apps. Nothing else moves: the texts, the keys, the questions and the rest after a press stay. On 2026-12-25 the owner looked for an update on a player with nine apps and took it for missing, as its row was the tenth. For the image after G.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn-ui mogrix_apps && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_journey`

### R36 A check that could not be done is not "Not signed"
- Kind: code
- Who: sonnet
- Needs: R35, R34
- Files: `targets/y2/apphost/src/inbox.rs`, `targets/y2/apphost/tests/inbox.rs`, `targets/y2/reborn/files/app_manager.rs`, `targets/y2/reborn/files/app_installer.rs`, `targets/y2/reborn/files/app_installer_tests.rs`, `targets/y2/reborn/files/ui_mogrix_apps.rs`, `targets/y2/reborn/files/ui_mogrix_apps_install_tests.rs`
- Red: `a_check_that_fails_is_unchecked_not_untrusted` (an `openssl` that cannot start, one that is killed and one that is too slow, and a key that cannot be read, give `Trust::Unchecked`; a wrong signature still gives `Untrusted`), `an_unchecked_file_is_looked_at_again` (the first look finds it unchecked: another look comes by itself after 5 seconds, at most 3 in a row, and a good result shows Update), `an_unchecked_file_says_so` (the row says "Not checked yet", and Select says "Could not check this file. Go to Home and open Apps again.")
- Fails with: the file is listed as "Not signed"
- Green: `check` in `inbox.rs` maps every `BundleError` other than a bad signature or a manifest that cannot be used to `Trust::Unchecked`, and nothing the file says of itself is shown for it either. It can never be installed from that row. While testing image G in the emulator, a good update was once shown as "Not signed"; `openssl` has 5 seconds, and a timeout was labelled the same way. The cause of that one case was not proven.
- Test: `cd targets/y2/apphost && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --offline --features testkit --test inbox && cd ../../.. && uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn-ui mogrix_apps && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_`

### R37 A new file is marked when Apps opens
- Kind: code
- Who: sonnet
- Needs: R35, R36
- Files: `targets/y2/reborn/files/ui_mogrix_apps.rs`, `targets/y2/reborn/files/ui_mogrix_apps_install_tests.rs`
- Red: `a_new_file_is_marked_when_apps_opens` (nine apps, the ninth was marked when Apps was left; on Home a file is found; Apps opens with the file marked and the list at its top), `a_file_found_just_after_opening_is_marked` (the file is found after Apps opened and before the first press: it is marked), `a_file_found_after_a_press_moves_nothing` (one turn of the wheel, then a file is found: the same app stays marked, as in `the_marked_row_stays_marked_when_a_file_appears`), `a_file_seen_before_is_not_marked_again` (Apps is left with an app marked and opened again with the same file waiting: the app is marked)
- Fails with: the ninth app is marked
- Green: `change_apps` knows which offered files are new. While Apps is not shown, it points the remembered place of Apps at the first new one. While Apps is shown and nothing was pressed since it opened, it marks that file. A file is new once: its key is kept until the file is gone. Coming back from a game is not an opening: the game's row stays marked. Found by R35: the row left behind stays marked, so with nine apps the new row at the top can be off the screen.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn-ui mogrix_apps && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_journey`

### R30 An app names its key file
- Kind: code
- Who: sonnet
- Needs: R29
- Files: `targets/y2/apphost/src/manifest.rs`, `targets/y2/apphost/src/keyfile.rs`, `targets/y2/apphost/src/lib.rs`, `targets/y2/apphost/src/testkit.rs`, `targets/y2/apphost/tests/manifest.rs`, `targets/y2/apphost/tests/keyfile.rs`
- Red: `key_file_is_optional`, `key_file_must_be_a_plain_name`, `key_file_is_given_once`, `the_key_is_handed_over`, `its_time_is_kept`, `the_first_storage_wins`, `without_a_key_nothing_changes`, `an_unchanged_key_is_not_written_again`, `a_new_key_replaces_the_old`, `a_link_or_folder_or_pipe_is_no_key`, `a_key_that_is_too_long_is_refused`, `links_in_the_home_are_not_followed`, `leftovers_are_no_hindrance`, `errors_do_not_show_the_key`
- Fails with: the manifest refuses `key_file`, and `hand_over` does nothing
- Green: files copied over USB belong to root with mode 0600, so an app (user 990) cannot read them (owner's player, 2026-12-25). A manifest may have `key_file`, a file name `[a-z0-9][a-z0-9_-]{0,63}`. `keyfile::hand_over(storage, name, home, user) -> io::Result<bool>` copies the file of that name from the first storage folder that has one into the app's home: a regular file of the app's user, mode 0600, with the source's time, written under another name and then renamed. True if it wrote one. The source is opened with `O_NOFOLLOW` and `O_NONBLOCK`, must be a regular file and at most 8 KiB. The home is the app's, so it is opened as a folder without following links and everything in it is done from that descriptor. No error holds any of the contents.
- Test: `cargo +1.99.0 test --manifest-path targets/y2/apphost/Cargo.toml --features testkit --test manifest --test keyfile`

### R31 Reborn hands over the key file
- Kind: code
- Who: sonnet
- Needs: R30
- Files: `targets/y2/reborn/files/app_manager.rs`, `targets/y2/reborn/files/app_keyfile_tests.rs`, `targets/y2/reborn/files/app_installer.rs`, `targets/y2/reborn/files/app_installer_tests.rs`, `targets/y2/reborn/transform.yaml`, `tests/y2/test_reborn_crate.py`
- Red: `an_app_gets_its_key_before_it_starts`, `a_changed_key_is_there_at_the_next_start`, `an_app_that_names_no_key_gets_none`, `without_a_key_the_app_starts`, `a_key_that_cannot_be_read_does_not_stop_the_app`, `the_log_does_not_show_the_key`
- Fails with: the key is not in the app's home
- Green: before each start of an app whose manifest has `key_file`, Reborn calls `hand_over` with the same storage folders in which it looks for `.run` files. If that fails the app starts all the same, and the log says so without any of the contents. An app that names none gets none.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 build --target-dir /mnt/build/y2/target-reborn --locked --offline -p mogrix-apphost --features testkit --bins && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_`

### R32 Recipes name a key file
- Kind: code
- Who: sonnet
- Needs: R29
- Files: `mogrix/y2/recipe.py`, `mogrix/y2/bundle.py`, `tests/y2/test_recipe.py`, `tests/y2/test_bundle.py`
- Red: `test_recipe_key_file_reaches_the_manifest`, `test_key_file_must_be_a_plain_name`, `test_key_file_given_twice_is_refused`, `test_bundle_key_file_must_be_a_plain_name`
- Fails with: `key_file` is an unknown field
- Green: `app.key_file` in a recipe is a file name `[a-z0-9][a-z0-9_-]{0,63}` and goes into the manifest as R30 reads it. A recipe without one gives the same bundle as before, byte for byte.
- Test: `uv run pytest -q tests/y2/test_recipe.py tests/y2/test_bundle.py`

## Lane P: On the player

One person and one agent, one step at a time. The player is `root@10.42.0.1` over USB, the only place where it answers. No player work before December 25.

- **Swap Reborn** always in this order: `/etc/init.d/S90reborn stop`; wait until `pidof reborn` and `pidof reborn-supervise` print nothing; `mount --bind` or `umount`; `/etc/init.d/S90reborn start`. `umount` fails while Reborn runs. Do not use `restart`.
- **Every start of the player drops the mount.** Do P5's mount again after each one, and check with `grep -q 'Close App' /usr/bin/reborn`.
- **If our Reborn fails five times** the screen says "Couldn't Start" and, on battery, the player turns off after ten minutes. Turn it on again: the mount is gone and the old Reborn starts.
- **If SSH does not answer after sleep,** turn the player off and on.
- **If the player does not start at all,** flash `/mnt/build/y2/power-images/Y2Linux/out/a-baseline-install/MT6582_preserve_data_scatter.txt` with SP Flash Tool. It keeps settings, music and the SSH key.
- Never accept a Software Update during this lane.
- The worker says what to press and look at; the owner presses the buttons and answers.

### P1 Choose the player (gate G2)
- Kind: owner
- Who: owner
- Needs: L8, L9, R12
- Do: Say that the comparison of the power images A, B and C is finished, and which Reborn this lane is measured against. Our rules are pinned to 84d58ab9 (R18), which is none of A, B and C: compare ours with a plain build of the same commit. Name one player. Agree in writing that Y2Linux will erase its Android and data partitions. Keep the stock v3.2.0 FM firmware folder; Y2Linux's `docs/BUILDING.md` section 3 lists the hashes to check. Never write another player's calibration data. The owner agreed on 2026-12-23 to their Y2 being erased.
- Test: `test -s docs/y2/evidence/P1.md`

### P2 Install stock Y2Linux with SSH
- Kind: owner
- Who: owner
- Needs: P1
- Do: If the player already runs one of the images made for the power comparison (`/mnt/build/y2/power-images/Y2Linux/out/*-install`), flash the one chosen in P1 with its `MT6582_preserve_data_scatter.txt`, which ticks only BOOTIMG and ANDROID. Otherwise use the same package's `MT6582_Android_scatter.txt` and follow its `install.md`; this erases settings, apps and radio firmware. All of these hold the owner's key: do not build another. Play one song. Record the version shown under Settings.
- Test: `ssh root@10.42.0.1 cat /etc/y2linux/versions.json` names the `reborn_source_commit` chosen in P1

### P3 Measure stock Reborn
- Kind: check
- Who: sonnet
- Needs: P2
- Do: Before changing anything, record: idle CPU over 10 minutes with the screen off; CPU while playing; memory of `reborn`; and battery percent over one hour idle. The player charges on USB and has no SSH without it, so run the battery part as a script on the player: first `mkdir -p /data/mogrix-dev`, then start the script with `setsid`, let it write the time and `/sys/class/power_supply/BAT0/capacity` and `status` to `/data/mogrix-dev` every minute, see that the first line is there, unplug, wait, plug in again and fetch the file. Leave out every line whose status is not `Discharging`. Save the exact commands and results to `docs/y2/evidence/P3.md`. R12 must have been built for this same release; if not, stop.
- Test: `test -s docs/y2/evidence/P3.md`

### P4 Rehearse going back
- Kind: check
- Who: sonnet
- Needs: P3
- Do: Copy the original `/usr/bin/reborn` to `/data/mogrix-dev/reborn.orig` and check its hash. Bind-mount that copy over `/usr/bin/reborn`, then take it away again, both times in the order given at the top of this lane. Confirm that a plain restart of the player also undoes the mount. Save the commands, hashes and results to `docs/y2/evidence/P4.md`.
- Test: `test -s docs/y2/evidence/P4.md`

### P5 Start our Reborn
- Kind: check
- Who: sonnet
- Needs: P4
- Do: Copy our `reborn` and `mogrix-app` to `/data/mogrix-dev`, and bind-mount `reborn` as in P4. `mogrix-app` is in `$W/image/Y2Linux/out/y2-build/buildroot/build/reborn-*/target/armv7-unknown-linux-gnueabihf/release/`. Run `mkdir -p /usr/share/mogrix`, then copy the test public key there as `app-key.pub` (make it with `openssl pkey -in /mnt/build/y2/test-key.pem -pubout`). If the root filesystem is read-only, stop and report. Start Reborn. With no apps installed, Home must look like stock. Play music for five minutes. Save the results to `docs/y2/evidence/P5.md`.
- Test: `ssh root@10.42.0.1 'grep -q "Close App" /usr/bin/reborn && pidof reborn && tail -n 20 /data/logs/system.log'`

### P6 Test app: draw, crash and freeze
- Kind: check
- Who: sonnet
- Needs: P5
- Do: The modes are `good`, `crash` and `freeze`; the ids are `test-good`, `test-crash` and `test-freeze`. For each mode make a folder with the ARM `bin/mogrix-testapp`, a script `bin/run` (mode 755, first line `#!/bin/sh`) containing `exec "$MOGRIX_APP_DIR/bin/mogrix-testapp" MODE`, and `licenses/` with mogrix's licence in it (an empty folder is refused). Bundle each from Python with `make_run(folder, manifest, key, out)` in `mogrix/y2/bundle.py` and the test key, and install with `PATH=/data/mogrix-dev:$PATH sh <file>.run`. For each of its modes: launch from the Apps menu with music playing, then recover. Record PASS or FAIL for: picture, wheel, Select, Back, held Back, held Power, crash, freeze, and music not stopping.
- Test: `test $(grep -c PASS docs/y2/evidence/P6.md) -ge 9 && ! grep FAIL docs/y2/evidence/P6.md`

### P7 Play LBreakoutHD
- Kind: owner
- Who: owner
- Needs: P6
- Do: Install the bundle named at the end of `docs/y2/evidence/L9.md` as in P6 and play for ten minutes with music, through several track changes. Film it. Answer: readable, paddle feel, smooth, any sound dropouts?
- Test: `test -s docs/y2/evidence/P7.md`

### P8 Measure and stress
- Kind: check
- Who: sonnet
- Needs: P7
- Do: Record frame rate, CPU and memory while playing. Launch and quit 20 times and compare open files, processes and memory. Then test, unplugged and with results written on the player as in P3, sleep and wake, five idle minutes, unplugging USB, a low battery warning, ten minutes of a game without a button pressed for five of them (does the platform slow it down?), and restarting the player with the high score kept.
- Test: `test -s docs/y2/evidence/P8.md`

### P9 Compare with stock
- Kind: check
- Who: sonnet
- Needs: P8
- Do: Repeat P3 exactly, unplugged, with our Reborn and no app running. Put both sets of numbers side by side, and note that image A has the private Bluetooth codecs while R12 is `--public`. The owner decides whether any difference is acceptable.
- Test: `test -s docs/y2/evidence/P9.md`

## Lane N: Sound for apps

One worker at a time; the rules of lane R apply. The first user is a Spotify player, which another session builds outside this repository.

**The owner's decisions (2026-12-23).** An app hands its sound to Reborn and never opens the sound device: so volume, balance, the volume limit, the equaliser and Bluetooth work as for music. After such an app ends, Reborn's own music stays paused; it goes on only if it was playing and the app never made a sound. While such an app is open, Reborn's own music cannot start. A silent app of this kind is closed after 30 minutes without a button, not 5. It is never closed for that while it can be heard.

**The contract.**
- The manifest key `"sound": true` is optional; `false` is refused. Hosts from before this refuse the key, which is right.
- Descriptor 5, named in `MOGRIX_SOUND_FD`, is a pipe that the app writes to: S16LE, stereo, 44100 Hz, no header, 16 KiB. It blocks when full. The app passes it to its children. Apps without the key do not get it.
- Host to app, message 107, QUIET: stop your sound. What is written after it is thrown away until the next KEY.
- KEY numbers 3 Play/Pause, 4 Next, 5 Previous, down and then up, only for apps with the key. Volume stays with Reborn.
- An app can be heard (`sounding()`) if a sample that is not zero was played in the last 30 seconds. Silence never keeps the player awake.

Reborn's FM radio is the pattern: a pipe from `arecord` into `Decoder::open_stream` in `playback.rs`.

### N1 A manifest may ask for sound
- Kind: code
- Who: sonnet
- Needs: D6, B6
- Files: `targets/y2/apphost/src/manifest.rs`, `targets/y2/apphost/tests/manifest.rs`, `mogrix/y2/bundle.py`, `mogrix/y2/recipe.py`, `tests/y2/test_bundle.py`, `tests/y2/test_recipe.py`
- Red: `sound_is_optional`, `sound_must_be_true`, `test_recipe_sound_reaches_the_manifest`, `test_no_key_gives_the_same_bytes`, `test_sound_must_be_true`
- Fails with: unknown field `sound`
- Green: `Manifest.sound: bool`. In a recipe it is `sound: true` under `app`.
- Test: `cargo +1.99.0 test --manifest-path targets/y2/apphost/Cargo.toml --features testkit --test manifest && uv run pytest -q tests/y2/test_bundle.py tests/y2/test_recipe.py`

### N12 Publishing an app with sound
- Kind: code
- Who: haiku
- Needs: N1, W2
- Files: `mogrix/y2/publish.py`, `tests/y2/test_publish.py`
- Red: `test_an_app_with_sound_is_published`, `test_sound_must_be_as_in_the_recipe` (both ways round), `test_a_manifest_with_sound_false_is_refused`.
- Fails with: the bundle is refused as "not one that mogrix writes"
- Green: When publish writes the manifest again to compare it, keep `sound`. Compare it with the recipe's, like name, exec and version.
- Test: `uv run pytest -q tests/y2/test_publish.py`

### N2 The sound pipe
- Kind: code
- Who: sonnet
- Needs: N1, H14
- Files: `targets/y2/apphost/src/spawn.rs`, `targets/y2/apphost/src/sys.rs`, `targets/y2/apphost/src/bin/mogrix-testapp.rs`, `targets/y2/apphost/tests/spawn.rs`, `targets/y2/apphost/tests/spawn_root.rs`, `targets/y2/apphost/tests/session.rs`, `targets/y2/apphost/tests/session_leaks.rs`, `targets/y2/apphost/tests/session_close.rs`, `targets/y2/apphost/tests/testapp.rs`, `targets/y2/reborn/files/app_manager.rs`, `targets/y2/reborn/files/app_manager_tests.rs`, `targets/y2/reborn/files/app_life_tests.rs`, `targets/y2/reborn/files/app_journey_tests.rs`
- Red: `a_sound_app_gets_descriptor_5`, `other_apps_do_not`, `the_pipe_ends_with_the_group`, `a_child_of_the_app_can_write_to_it`, `the_read_end_does_not_leak_to_any_app`
- Fails with: descriptor 5 is closed
- Green: `SpawnSpec.sound` and `App::take_sound()`, which gives the read end, non-blocking. Every `SpawnSpec` in the tests gets the new field and nothing else changes there. In Reborn only the new field is set, from the manifest. The test app gets a mode `sound` that writes a 440 Hz tone until Select, then silence.
- Test: `cargo +1.99.0 test --manifest-path targets/y2/apphost/Cargo.toml --features testkit && uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 check --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn --all-targets`

### N3 QUIET, media keys and the longer idle time
- Kind: code
- Who: sonnet
- Needs: N2
- Files: `targets/y2/apphost/src/proto.rs`, `targets/y2/apphost/src/session.rs`, `targets/y2/apphost/tests/proto.rs`, `targets/y2/apphost/tests/session.rs`, `targets/y2/apphost/src/bin/mogrix-testapp.rs`, `targets/y2/reborn/files/app_input.rs`, `targets/y2/reborn/files/app_manager.rs`
- Red: `quiet_is_107`, `media_keys_are_3_to_5`, `a_sound_app_is_idle_after_30_minutes`, `other_apps_still_after_5`, `keep_alive_puts_the_idle_close_off`, `the_idle_close_comes_back_without_it`
- Fails with: `todo!()`
- Green: `ToApp::Quiet`, `Key::{PlayPause, Next, Previous}`, `Session::{quiet, keep_alive, take_sound}`. The limit comes from whether the session has sound. The test app and Reborn change only where a `match` has to name the new values.
- Test: `cargo +1.99.0 test --manifest-path targets/y2/apphost/Cargo.toml --features testkit `

### N4 Reading the pipe
- Kind: code
- Who: sonnet
- Needs: N3
- Files: `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/app_manager.rs`, `targets/y2/reborn/files/app_sound.rs`, `targets/y2/reborn/files/app_sound_tests.rs`
- Red: `a_tone_is_sounding`, `zeros_are_not`, `sounding_ends_30_seconds_after_the_last_sound`, `quiet_throws_away_until_a_key`, `a_gap_ends_the_stream`, `half_a_sample_is_kept_for_the_next_read`, `the_app_never_blocks_the_loop`, `the_thread_ends_with_the_app`
- Fails with: `todo!()`
- Green: A feeder thread with an injected clock and no sound device: it reads the pipe, notes what can be heard, and gives a stream with a WAV header. Two seconds without data end the stream; new data begins the next.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 build --target-dir /mnt/build/y2/target-reborn --locked --offline -p mogrix-apphost --bins && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_`

### N5 Playing it
- Kind: code
- Who: sonnet
- Needs: N4
- Files: `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/app_manager.rs`, `targets/y2/reborn/files/app_sound.rs`, `targets/y2/reborn/files/app_sound_tests.rs`
- Red: `a_tone_reaches_the_sink`, `volume_and_balance_apply`, `the_volume_limit_is_kept`, `the_equaliser_applies`, `the_speaker_gets_mono`, `bluetooth_uses_its_own_rate`, `a_sink_that_cannot_open_sends_quiet_and_says_so`
- Fails with: nothing reaches the sink
- Green: With a pretend sink. A second `Playback`, so that the queue and the session file stay as they are. Plan its output as `load()` in `runtime/transport.rs` does, and copy volume and balance on every pass. No path may reach the device without the limit.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 build --target-dir /mnt/build/y2/target-reborn --locked --offline -p mogrix-apphost --bins && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_`

### N13 A short delay
- Kind: code
- Who: sonnet
- Needs: N5
- Files: `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/app_sound.rs`, `targets/y2/reborn/files/app_sound_tests.rs`
- Red: `at_most_350_ms_wait_before_the_sink`, `a_short_sound_is_heard_at_once`, `the_sound_does_not_stutter`, `radio_and_music_buffer_as_before`
- Fails with: about 1,600 ms wait before the sink, and a short sound waits for the end of its stream
- Green: Only an app's stream takes a short path: known to be WAV, so a small probe and a small read buffer in `open_stream` (`media.c`), and smaller blocks and a shorter queue in its own `Playback`. Radio, FM and music keep theirs.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 build --target-dir /mnt/build/y2/target-reborn --locked --offline -p mogrix-apphost --bins && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_`

### N6 Start and end
- Kind: code
- Who: sonnet
- Needs: N13
- Files: `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/app_manager.rs`, `targets/y2/reborn/files/app_sound.rs`, `targets/y2/reborn/files/app_sound_life_tests.rs`
- Red: `music_pauses_and_lets_go_before_the_start`, `it_says_that_music_is_paused`, `music_stays_paused_after_an_app_that_sounded`, `a_failed_start_resumes_music`, `a_silent_crash_resumes_music`, `a_crash_leaves_the_output_free`, `music_cannot_start_meanwhile`, `apps_without_the_key_leave_music_alone`
- Fails with: music still plays
- Green: `pause()`, `release_hold_with(true)` and `stop_and_wait` before the start. The toast is "Music paused for NAME".
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 build --target-dir /mnt/build/y2/target-reborn --locked --offline -p mogrix-apphost --bins && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_`

### N7 Buttons
- Kind: code
- Who: sonnet
- Needs: N6
- Files: `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/app_manager.rs`, `targets/y2/reborn/files/app_input.rs`, `targets/y2/reborn/files/app_input_tests.rs`, `targets/y2/reborn/files/app_buttons_tests.rs`
- Red: `media_keys_reach_a_sound_app`, `also_with_the_screen_off`, `bluetooth_buttons_too`, `volume_stays_with_reborn`, `an_app_without_the_key_is_as_before`, `the_wheel_makes_no_click`, `a_key_drops_sound_that_waits`
- Fails with: `Routed::Music` comes back
- Green: Hooks in `input` and in `remote_and_shutdown`, where Bluetooth buttons arrive without passing `AppInput`. Bluetooth Play, Pause and Toggle all send KEY 3, because headphones see Reborn as paused.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 build --target-dir /mnt/build/y2/target-reborn --locked --offline -p mogrix-apphost --bins && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_`

### N8 Staying awake
- Kind: code
- Who: sonnet
- Needs: N7
- Files: `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/app_manager.rs`, `targets/y2/reborn/files/app_sound.rs`, `targets/y2/reborn/files/app_sound_life_tests.rs`, `targets/y2/reborn/files/app_sound_awake_tests.rs`
- Red: `sounding_holds_off_sleep_and_the_idle_close`, `silence_allows_both`, `a_short_power_press_only_darkens`, `wifi_stays_on`, `loud_listening_counts`, `the_sleep_timer_sends_quiet`, `sleep_closes_the_output`, `music_stays_paused_after_an_idle_close_or_sleep`, `hooks_are_applied`
- Fails with: sleep is requested while the app plays
- Green: `|| self.apps.sounding()` in `wifi_idle_tick`, `automatic_sleep_tick`, `prepare_sleep`, `on_platform`, `loud_listening_tick`, `sleep_timer_tick` and `observations`. N6 lets the music go on after an app that never made a sound. That is for a start that failed, a crash or the owner closing it, not for an idle close or after a sleep, when nobody may be listening: forget `interrupted` there. The Files list includes `targets/y2/reborn/files/app_sound_life_tests.rs`, to change a test only if this breaks it.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 build --target-dir /mnt/build/y2/target-reborn --locked --offline -p mogrix-apphost --bins && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_`

### N9 The output changes
- Kind: code
- Who: sonnet
- Needs: N8
- Files: `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/app_manager.rs`, `targets/y2/reborn/files/app_sound.rs`, `targets/y2/reborn/files/app_sound_awake_tests.rs`, `targets/y2/reborn/files/app_sound_output_tests.rs`
- Red: `unplugging_sends_quiet_and_says_so`, `a_lost_bluetooth_peer_sends_quiet`, `new_headphones_take_over`, `another_volume_level_opens_again`, `a_media_key_brings_wifi_back`, `an_app_paused_on_headphones_stays_awake_as_music_does`
- Fails with: sound goes on in the old output
- Green: Compare the wanted and the open output on every pass; hooks in `jack_changed`, `bluetooth_peer_lost` and `load`. Sound must never move by itself from headphones to the speaker. After N8, Wi-Fi goes off in the dark while a streaming app is paused: a media key for an app with sound brings it back as lighting the screen does, with the screen staying dark. An app with sound that falls silent on connected Bluetooth headphones gets the hold that paused music gets (`headset_paused` in `automatic_sleep_tick`), counted from its last sound, or the headphones' own Play button is dead after about 90 seconds.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 build --target-dir /mnt/build/y2/target-reborn --locked --offline -p mogrix-apphost --bins && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_`

### N10 Nothing broke
- Kind: check
- Who: sonnet
- Needs: N9
- Do: Repeat R11 with the sound tasks in. Save to `docs/y2/evidence/N10.md`.
- Test: `test -s docs/y2/evidence/N10.md`

### N14 Room for a bigger app
- Kind: code
- Who: sonnet
- Needs: R16, H6, A15
- Files: `targets/y2/apphost/src/sys.rs`, `targets/y2/apphost/tests/spawn.rs`, `targets/y2/reborn/files/app_manager.rs`, `targets/y2/reborn/files/app_manager_tests.rs`, `mogrix/y2/hostsim.py`, `tests/y2/test_hostsim.py`
- Red: `an_app_may_open_256_files` (the child reads its own limits), `test_an_app_may_open_256_files` (the same in HostSim), `an_app_may_have_64_processes` (the limit that Reborn passes on)
- Fails with: the limits are 64 files and 32 processes
- Green: 256 open files and 64 processes (threads count) for every app. Reason, measured in an emulated player on 2026-12-24: Spotify's Soloist, only waiting to be paired, has 31 files open in one process, and with its app 13 threads; playback adds connections, cache files and sound threads, not measured yet. The limits stay hard limits, set before the change of user as now. Correct every comment and document that names the old numbers.
- Test: `cargo +1.99.0 test --offline --manifest-path targets/y2/apphost/Cargo.toml --features testkit --test spawn; A=$?; cargo +1.99.0 build --offline --manifest-path targets/y2/apphost/Cargo.toml --features testkit --bins; uv run pytest -q tests/y2/test_hostsim.py; B=$?; uv run mogrix y2 reborn; cd /mnt/build/y2/ours/Y2Reborn && export PKG_CONFIG_PATH=/mnt/build/y2/prefix/hostlibs/lib/pkgconfig LD_LIBRARY_PATH=/mnt/build/y2/prefix/hostlibs/lib && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_manager && [ $A$B = 00 ]`

### N15 Health stays good after an app's sound
- Kind: code
- Who: sonnet
- Needs: R18
- Files: `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/app_sound_tests.rs`, `targets/y2/reborn/files/app_sound_life_tests.rs`, `targets/y2/reborn/files/observability_ended_tests.rs`
- Red: `a_worker_that_ended_owes_no_heartbeat` (Observer, with a deadline of 0), `an_apps_player_that_closed_owes_nothing` (an app's `AppPlayer` played, was silent for `KEPT` and closed: neither `audio` nor `playback` is owed), `an_app_that_dies_owes_nothing` (the player is dropped in the middle of a sound), `music_after_an_app_is_watched_again` (Reborn's own player beats as before)
- Fails with: `audio` and `playback` are still owed after the app's player has ended
- Green: An app has a `Playback` of its own, and its two threads use the same heartbeat names as Reborn's own. When they end, the last beat stays (the guard of `Observer::idle` even writes a new one as it is dropped), and Reborn's own threads are idle, so nobody renews it: 10 to 20 seconds later `health` is `failed` with `worker_audio: heartbeat deadline exceeded`, an ERROR is logged and a diagnostic bundle is written. Found in the emulated image E (R17). Add a way to `Observer` to end a worker, and call it as the last thing that the decoder thread and the output thread do, on every way out. A beat of Reborn's own thread that is removed by chance comes back with its next pass. No sleeps of 10 s in tests: ask the `Observer` what is owed.
- Test: `uv run mogrix y2 reborn; cd /mnt/build/y2/ours/Y2Reborn && export PKG_CONFIG_PATH=/mnt/build/y2/prefix/hostlibs/lib/pkgconfig LD_LIBRARY_PATH=/mnt/build/y2/prefix/hostlibs/lib && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn-observability; A=$?; cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_sound && [ $A = 0 ]`

### N11 Sound on the player
- Kind: check
- Who: sonnet
- Needs: N10, P6
- Do: With the test app's `sound` mode, installed as in P6, and the volume low at first: wired headphones, speaker, Bluetooth, unplugging, Bluetooth going away, killing Reborn, 30 minutes with the screen off on Wi-Fi, the delay from Play/Pause to silence, dropouts, and memory. Also record `ls -l /dev/snd` and whether a wired headset's button does anything. One PASS or FAIL line for each in `docs/y2/evidence/N11.md`.
- Test: `test -s docs/y2/evidence/N11.md && ! grep FAIL docs/y2/evidence/N11.md`

## Lane D: Installing on the player itself

Same rules as lane R: one worker at a time.

### D1 Find `.run` files
- Kind: code
- Who: haiku
- Needs: H12
- Files: `targets/y2/apphost/src/bundle.rs`, `targets/y2/apphost/src/inbox.rs`, `targets/y2/apphost/tests/inbox.rs`
- Red: `finds_runs_in_the_apps_folder_of_each_storage`, `ignores_other_and_hidden_files`, `unfinished_copy_is_not_offered` (size must match the manifest), `untrusted_file_is_shown_as_untrusted`, `missing_storage_is_empty`, `stops_at_50_files`.
- Fails with: `todo!()` in `waiting`
- Green: `waiting(roots, key) -> Vec<Waiting>`. Look in `Apps/` under `/media/internal` and `/media/sd`. Add `Bundle::header(path, key)`, which reads and checks only the first 16 KiB; hash the payload when installing.
- Test: `cargo +1.99.0 test --manifest-path targets/y2/apphost/Cargo.toml --features testkit --test inbox`

### D2 Install in the background
- Kind: code
- Who: sonnet
- Needs: D1, R14
- Files: `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/ui_mogrix_apps.rs`, `targets/y2/reborn/files/app_manager.rs`, `targets/y2/reborn/files/app_installer.rs`, `targets/y2/reborn/files/app_installer_tests.rs`
- Red: `install_does_not_block_the_loop`, `result_message_for_each_error`, `only_one_at_a_time`, `cannot_update_a_running_app`, `list_refreshes_after_install`, `waiting_files_reach_the_ui`, `never_runs_the_stub` (change the stub so that running it would create a file), `installer_hooks_are_applied` (each hook call is in the transformed files).
- Fails with: `todo!()` in the installer
- Green: Messages: trusted key wrong or signature bad, "This app isn't signed for this player"; file damaged or cut short, "The file is damaged. Copy it again."; no space, "Not enough space"; app running, "Close the app first"; anything else, "Couldn't install the app". One worker thread that calls `mogrix-apphost`. `Refresh` also calls `waiting()` and puts the result in `ui.apps`. Tests get their `.run` files from `testkit`: add `mogrix-apphost` with that feature to Reborn's `[dev-dependencies]`. They must not start programs themselves, because the architecture guard forbids it.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_installer`

### D3 Install, update and remove screens
- Kind: code
- Who: sonnet
- Needs: D2
- Files: `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/ui_mogrix_apps.rs`, `targets/y2/reborn/files/app_manager.rs`, `targets/y2/reborn/files/app_installer.rs`, `targets/y2/reborn/files/ui_mogrix_apps_install_tests.rs`, `targets/y2/reborn/files/app_installer_tests.rs`
- Red: Using only wheel, Select and Back: `waiting_file_is_listed_as_install_or_update`, `confirmation_shows_name_version_and_size`, `cancel_is_the_default`, `untrusted_cannot_be_installed`, `hold_select_offers_remove`, `remove_asks_about_saved_data`, `apps_row_shows_on_home_when_a_file_is_waiting`, `confirming_sends_install` (the effect comes out, with the file's path), `an_installed_file_is_not_offered_again`, `nothing_more_is_offered_while_installing`. In `app_installer_tests.rs`: `remove_does_not_block_the_loop`, `a_running_or_updating_app_is_not_removed`, `an_app_being_removed_does_not_start`, `remove_keeps_the_saved_data_or_not_as_asked`, `a_remove_that_reborns_end_cuts_off_leaves_all_or_nothing`.
- Fails with: no Install row for a waiting file; `AppsRequest::Remove` does nothing
- Green: Reborn's confirmation dialog cannot be used: `ConfirmAction` is a fixed list and `confirm_copy` returns fixed text. Draw the confirmation as a view of the Apps screen in `ui_mogrix_apps.rs`, looking like that dialog. It needs a heading "Install This App?", which D5 looks for. Reuse the context menu for Remove. The file of a version that is installed stays in `ui.apps.waiting`: do not list it; list another version as an update. While `ui.apps.installing` is set show "Installing…" on that row and send no second request. `AppsRequest::Remove` is handled here too: `install::remove` on D2's worker thread, under the same claim that keeps an app from running and being replaced at once, one job at a time. Messages: "NAME removed", "Close the app first", "Couldn't remove the app".
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 build --target-dir /mnt/build/y2/target-reborn --locked --offline -p mogrix-apphost --bins && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline --no-fail-fast -p reborn-ui -p reborn -- mogrix_apps app_installer`

### D4 Whole journey without a player
- Kind: check
- Who: sonnet
- Needs: D3
- Do: Write in `targets/y2/reborn/transform.yaml`, `targets/y2/reborn/files/ui_mogrix_apps.rs`, `targets/y2/reborn/files/app_manager.rs`, `targets/y2/reborn/files/app_installer.rs`, `targets/y2/reborn/files/app_journey_tests.rs`, `targets/y2/reborn/files/app_installer_tests.rs`: `install_launch_leave_update_remove`, using only simulated inputs and a real host bundle. `hundred_launches_leak_nothing`. They passed at once on 2026-12-23, as every part already had its tests, so this is a check: break each step on purpose and see the tests notice. In `app_installer_tests.rs` change only `no_install_wakes_the_loop`, in the red commit: it failed once in 6 runs (7 jobs ended, 6 expected), probably because it reads the count before the previous job is marked as ended. Find the cause first. Counting open files needs `"/proc/`, which `architecture_guard` refuses in `app/reborn/src`: add a rule that gives its `ALLOWED` list one more entry for the test file, with its reason, and raises the array's length. Run the whole guard test.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 build --target-dir /mnt/build/y2/target-reborn --locked --offline -p mogrix-apphost --bins && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_journey`

### D6 An older file is not an update
- Kind: code
- Who: sonnet
- Needs: D4
- Files: `targets/y2/reborn/files/ui_mogrix_apps.rs`, `targets/y2/reborn/files/ui_mogrix_apps_install_tests.rs`, `targets/y2/reborn/files/app_journey_tests.rs`
- Red: `an_older_file_is_not_offered` (1.9 when 1.10 is installed; 1.2.3 when 1.2.4 is; 1.2 when 1.2.1 is), `an_unclear_order_is_offered` (1.0-beta and 1.0 either way round, a and b, 1.x and 1.2), `an_older_file_is_offered_once_the_app_is_removed`, `huge_numbers_do_not_overflow`; in the journey, the first file is not offered after the update.
- Fails with: the older file is listed as "Update"
- Green: After an update the old file is still in storage and was offered as "Update". Leave a trusted file out of the list, as one of the installed version is, when its version is clearly older: split both at `.`, `-` and `+`; at the first part that differs, both are numbers and the file's is lower, or the file's version ends there and the installed one goes on with a number. In every other case offer it: a real update must never disappear. A file that is being installed stays listed.
- Test: `uv run mogrix y2 reborn && cd /mnt/build/y2/ours/Y2Reborn && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn-ui mogrix_apps && cargo +1.99.0 test --target-dir /mnt/build/y2/target-reborn --locked --offline -p reborn app_journey`

### D5 Whole journey on the player
- Kind: owner
- Who: owner
- Needs: D6, P9
- Do: After R11 and R12 are repeated, check that the new `reborn` contains `Install This App?`, copy it to `/data/mogrix-dev` and mount it as in P5. Make two builds of the `.run` with different version numbers, the second higher, so that updating can be tried: a new build of the same version is not offered. Then copy the `.run` into `Apps` over USB, unplug, then install, play, update and remove using only the player's controls. Film it.
- Test: `test -s docs/y2/evidence/D5.md`

## Lane F: Firmware and updates

### F1 Decide on our own images (gate G3)
- Kind: owner
- Who: owner
- Needs: P9
- Do: Yes or no to publishing Y2Linux images with our Reborn, key and update channel. On yes, also say whether images carry the owner's own Last.fm key; without one they have no Last.fm. The owner also makes two key pairs on their own computer, keeps the private halves outside every repository and off this server, and has a backup of each. The update key: `python3 tools/update/package.py keygen --private PATH` in Y2Linux, whose folder must have mode 0700; it prints the public half as hex, and openssl's format does not work. The app-signing key: `openssl genpkey -algorithm ed25519 -out PATH`, then `openssl pkey -in PATH -pubout`. The coordinator puts the public halves in `targets/y2/y2linux/files/` as `update-key.pub` (the 64 hex digits) and `app-key.pub`, and writes `channel.json` beside them for the address the owner names, with the same fields as Y2Linux's `tools/update/channel.json`: `manifest_url`, `index_url`, `release_url` with `{tag}`, and `allowed_redirect_hosts`. `F1.md` records the answers, the address and which computer holds the private keys, never the keys. On yes the coordinator also adds a task for the signed release list (`releases.json` and `releases.sig`), which the image's own channel needs and no task makes yet: `tools/update/package.py` has only the function `release_index` for it, no command. F4 does without it. Yes means rebuilding, testing and hosting one for each upstream release we follow. On no, stop this lane and document the SSH-only install.
- Test: `test -s docs/y2/evidence/F1.md`

### F2 Our image's differences
- Kind: code
- Who: sonnet
- Needs: F1, D4
- Files: `targets/y2/y2linux/pin.yaml`, `targets/y2/y2linux/transform.yaml`, `targets/y2/y2linux/files/*`, `mogrix/y2/firmware.py`, `mogrix/y2/reborn.py`, `mogrix/y2/cmd_firmware.py`, `tests/y2/test_firmware.py`
- Red: `check_rootfs(folder)` is tested on small fake root folders, one good and one bad for each rule: `test_good_rootfs_passes`, `test_upstream_update_key_is_refused`, `test_upstream_channel_is_refused`, `test_missing_app_key_is_refused`, `test_missing_mogrix_app_is_refused`, `test_missing_user_990_is_refused`, `test_official_name_is_refused` (a build id that starts with `Y2LINUX-`, as in `tools/production/release.json`), `test_private_key_is_refused` (PEM, and the update key's own format: any file of 64 bytes that ends in the 32 bytes of `update-key.pub`), `test_report_upload_file_is_refused` (`/usr/share/y2linux/report-upload.json`), `test_wrong_build_epoch_is_refused` (`/etc/y2linux/build-epoch` is not the pinned commit's date), `test_lastfm_key_file_is_refused` (`/usr/share/reborn/lastfm-api.json`, unless F1 says the owner supplies their own key). Then `test_commit_has_the_pinned_commits_date`, `test_prepare_twice_keeps_cache_and_builds`, and `test_rules_apply_to_y2linux`: transform a fresh clone of the pinned commit and check each changed file.
- Fails with: `NotImplementedError` from `check_rootfs`
- Green: `pin.yaml` names the commit that R12 built: the tip of the local branch `y2-tools` in `$W/src/Y2Linux`, not the tag, which no longer builds (O5). `uv run mogrix y2 firmware prepare` calls `reborn.make_tree` with that source, these rules, `$W/fw/Y2Linux` and `$W/fw/report-linux` for the report, and so transforms and commits, because Y2Linux refuses uncommitted changes. It is not R12's `$W/image/Y2Linux`: `make_tree` refuses a folder it did not make. `make_tree` deletes and commits by a fixed list of exceptions, so give it a `keep` parameter and pass `.cache` and `out`: they survive a second run and are never committed. Running it again gives the same tree. It must be run once before `.cache` is there, as it refuses a folder with anything in it that it did not make. Also give `make_tree` the commit's date as a parameter, and pass the pinned commit's own: the image takes its earliest valid clock from that date, and with today's fixed 2000-01-01 no HTTPS and so no update would ever work. `prepare` also makes our Reborn beside it, in `$W/fw/Y2Reborn`, because `build.py` always takes that folder and other workers rewrite `$W/ours/Y2Reborn`. `--sequence N` and `--broken-reborn` are for F3's test builds. `uv run mogrix y2 firmware check FOLDER` runs `check_rootfs`. The rules change `tools/production/release.json`, `tools/update/trust.json`, `tools/update/channel.json`, `buildroot/package/reborn/reborn.mk` (to install `mogrix-app`) and `buildroot/board/y2/post-build-production.sh`, which installs `/usr/share/mogrix/app-key.pub` and adds user and group `mogrix` with number 990, shell `/bin/false`: the stock image has none. The values: in `release.json`, `build_id` is `MOGRIX-` and then upstream's without its `Y2LINUX-`, `update_sequence` is upstream's plus 1 unless `--sequence` gives another, and the rest stays. In `trust.json` both upstream keys go and one comes: id `mogrix-release-1`, purpose `release`, status `active`, `public_key_hex` from `update-key.pub`, `minimum_sequence` 1, `maximum_sequence` 2147483647, `allow_downgrade` false. `channel.json` is F1's file. If the pinned commit has Y2Linux's pull request 18, which turns the `ota` capability off, a rule turns it on again in `platform/capabilities.json` and changes that pull request's test (`test_updates_never_come_from_another_projects_releases`) to refuse only upstream's address: without `ota` the player has no update screen for F4. `--broken-reborn` installs the built `rebornctl` as `/usr/bin/reborn`: it is an ARM program, which `validate.py` demands, and without arguments it ends at once with 2, so that the update's health check fails; `check_rootfs` refuses it, with a red test `test_broken_reborn_is_refused`. The new image is built and checked in F3.
- Test: `uv run pytest -q tests/y2/test_firmware.py`

### F3 Check the update package offline
- Kind: check
- Who: sonnet
- Needs: F2
- Do: Work in `$W/fw/Y2Linux`. **Room first:** a build takes 7 GB, a package 0.2 GB, and two builds are there at once, so have 16 GB free before starting. Once the comparison of the power images is over, ask the owner before deleting `$W/power-images/Y2Linux/out/b-fixed-player` and `c-fixed-player-sleep` (14 GB); keep every `*-install`. Run `uv run mogrix y2 firmware prepare`, then move (not copy) `.cache` there from `$W/image/Y2Linux`, and check that `$W/fw/Y2Reborn` has the tree of the last R11. Make three builds, one after the other: **one**, plain; **two**, `--sequence` one higher; **three**, one higher again with `--broken-reborn`. For each, and finish all four steps before the next `prepare`, as `package.py` wants the commit it was built from:
  1. `uv run mogrix y2 firmware prepare`, then `python3 tools/production/build.py --output out/NAME --public`. Without `--public` the image holds Bluetooth codecs that may not be published. `--resume buildroot` is refused after the commit changed.
  2. `uv run mogrix y2 firmware check` on its `buildroot/target`. Build three must be refused, for its Reborn only.
  3. `python3 tools/production/package.py --build out/NAME --output out/NAME-install --public --stock $W/stock-v3.2.0-fm/official/y2_v3.2.0_FM-20260813`, then `python3 tools/production/validate.py out/NAME-install --build out/NAME`.
  4. The owner signs, as the key is on their computer: `python3 tools/update/package.py package --image Y2ROOT.img --bootimg BOOTIMG.img --recovery RECOVERY.img --versions metadata/versions.json --private KEY --key-id mogrix-release-1 --sequence N --rollback-allowed --output FOLDER`, with the files of `out/NAME-install`. Ask for this, never copy the key here, and get the signed folder back. Then delete build two's `out/two` before build three; keep build one.

  Right after build one, run Y2Linux's test suite: `python3 tools/build/run.py --output out/one -- sh /project/tools/production/tests.sh`. For the update check itself, compile `tools/update/core.c` with build one's `buildroot/host/bin/arm-linux-gcc` (this computer has no sodium and json-c headers) and run it with `qemu-arm-static -L` build one's `buildroot/target`. Take the test folder's layout from `tests/test_platform_update.py`, which deletes its own, in a small script that keeps it, with build one's `trust.json` and `update-compat.json`. It must accept build two, and refuse upstream's own signed package (download the newest from the address in upstream's `channel.json`), a changed byte, and an older sequence (put build two's sequence in the compat file and offer build one). For F4 also make `out/one-recovery/`: build one's `RECOVERY.img` and the scatter from `make_recovery_scatter` in `tools/production/layout.py`, which selects only RECOVERY. Save the exact commands and one PASS or FAIL line for each check to `docs/y2/evidence/F3.md`.
- Test: `grep -q PASS docs/y2/evidence/F3.md && ! grep FAIL docs/y2/evidence/F3.md`

### F4 Update a real player
- Kind: owner
- Who: owner
- Needs: F3, D5
- Do: All flashing is with SP Flash Tool, Download Only. Stop if it offers to format, or shows other rows than named here.
  1. **Keep the old RECOVERY first:** read back `0x1000000` bytes. The start depends on the tool's mode, which its log shows: `0x4180000` with the legacy DA (`EMMC_PART_UNKNOWN` or `NUTL_ADDR_LOGICAL`), `0x3900000` if it really selects EMMC_USER (`metadata/readback-plan.json` in the package). Never `0x2d80000`: that is the address in the scatter, and reading there gives other partitions with the right size. The worker checks the file before anything else happens: 16777216 bytes, starts with `ANDROID!`, holds `RECOVERY` near the start of its ramdisk, and is not the same as BOOTIMG. If any of this fails, stop. Keep it with its hash as `RECOVERY.img` in a folder of its own, `old-recovery/`, with a copy of `one-recovery/`'s scatter. The stock firmware folder's `recovery.img` is the second way back. Also copy the player's `/data/updates/accepted.json`, if there is one: build two's sequence must be higher than any in it.
  2. Flash build one with `one-install/MT6582_preserve_data_scatter.txt`, which selects BOOTIMG and ANDROID only. `/data` stays, and with it the SSH key, settings, music and apps.
  3. Flash `one-recovery/`, which selects RECOVERY only. An update writes the RECOVERY of its own package anyway, but this tries it out before one depends on it. Then `y2-platform update probe-recovery` must show "Recovery works".
  4. Put signed build two on a private web address over HTTPS, with a certificate the player's curl trusts, and write `{"manifest_url": "https://HOST/PATH/manifest.json"}`, without a query, to `/data/updates/channel.json` on the player. It overrides the channel in the image and turns the release list off. A redirect to a host the image does not list is refused.
  5. Update to build two over Wi-Fi, and confirm that apps and scores survive.
  6. Put build three at the same address and update to it, with the charger connected. Its Reborn does not start, so the screen stays without a picture. It does not go back until it is restarted: wait 5 minutes, see over SSH that `/data/updates/state.json` says `RollbackPending`, then restart the player. RECOVERY puts build two back and starts it, and the state is `RolledBack`.
  7. **Go back to stock Y2Linux:** remove `/data/updates/channel.json`, flash as at the top of lane P, and flash `old-recovery/`. Our image does not trust upstream's updates, so this cannot be done by an update.

  Record what each step erased.
- Test: `test -s docs/y2/evidence/F4.md`

### F5 Follow a newer Reborn
- Kind: check
- Who: sonnet
- Needs: R11
- Do: Point `targets/y2/reborn/pin.yaml` at the next upstream release (or, if there is none, the one before) and run R1 to R11 again. Record which rules needed a change. A rule that no longer matches must fail the build; never loosen its count. Save to `docs/y2/evidence/F5.md`.
- Test: `test -s docs/y2/evidence/F5.md`

## Lane W: Publishing

### W1 Release bundle
- Kind: owner
- Who: owner
- Needs: D5
- Do: Use the app-signing key from F1. If F1 was no, make one now and keep it outside the repository with a backup. Build and sign the release bundle with it.
- Test: `test -s docs/y2/evidence/W1.md`

### W2 Files for the website
- Kind: code
- Who: haiku
- Needs: B6
- Files: `mogrix/y2/publish.py`, `mogrix/y2/cmd_publish.py`, `tests/y2/test_publish.py`
- Red: `test_folder_has_run_source_checksums_and_page`, `test_checksums_match`, `test_source_contains_original_archive_rules_and_build_steps` (needed for GPLv3), `test_page_states_release_risks_and_unofficial`, `test_test_key_bundles_are_refused`.
- Fails with: `NotImplementedError` from the publish stub
- Green: `uv run mogrix y2 publish --key RELEASE.pub --out DIR` refuses any bundle that key does not verify. It writes a local folder only. It must not upload.
- Test: `uv run pytest -q tests/y2/test_publish.py`

### W3 Owner approves (gate G4)
- Kind: owner
- Who: owner
- Needs: W1, W2
- Do: Read the page and file list. Say where the website source and upload process are. Approve or change.
- Test: `test -s docs/y2/evidence/W3.md`

### W4 Upload and check
- Kind: check
- Who: coordinator
- Needs: W3
- Do: Upload the approved folder to `/y2/` on the package site, apart from the IRIX files. Download everything again and compare checksums. Confirm the IRIX bundle page is unchanged. Save the results to `docs/y2/evidence/W4.md`.
- Test: `curl -fsI https://packages.mogrix.unxmaal.com/y2/SHA256SUMS`
