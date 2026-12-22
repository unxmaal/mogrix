# Mogrix on Y2Linux — rules-driven Reborn application host

**Date:** 2026-12-22  
**Status:** Plan only, revised after a source review. Nothing has been built or run on a player.  
**Audience:** Engineering agents working on mogrix, Y2Linux and Y2Reborn.  
**First app:** LBreakoutHD 1.2.4, an existing Linux game (section 9).

## 1. Decision and scope

Build a small, user-facing application hosting facility for the Innioasis Y2. Treat Reborn itself as a mogrix transformation target: take pristine upstream source, apply declarative transformation rules, build and qualify the resulting executable against the matching Y2Linux release.

**Do not maintain a conventional divergent Reborn fork or a hand-maintained patch series.** Mogrix has already demonstrated that a rules file can express changes to an upstream codebase. Reuse that mechanism. The durable engineering assets are the rule definitions, stable application-facing contract, and behavioral regression tests. Any generated diff or transformed source tree is a derived build artifact.

The purpose is to port and package **existing Linux apps** for the Y2. Do not write new games. The initial development workflow may use SSH, but the device owner must not need it. IRIX code, rules and bundles stay unchanged.

### Product requirements (not topics for renegotiation)

- The Y2 is a music appliance with a 480×360 screen, click wheel and a handful of buttons. Design for those controls, not for a desktop Linux user.
- The owner can install, launch, exit, update and remove apps using the device itself, without typing commands, SSH, a keyboard, a reboot or a separate computer controlling the device. Transferring the bundle onto the device is distinct from installing it; MTP, removable storage and existing Wi-Fi file sharing are acceptable transports.
- Reborn remains the primary interface and music player.
- Retain music playback during foreground applications. Restore the Reborn interface after ordinary exit, application crash or hang.
- Installed packages and saved application data survive supported Y2Linux OTA updates; restoring the host integration must be part of the release process.
- Keep idle battery life, playback, suspend behavior and stability no worse than the matched unmodified release, within a measured acceptance envelope.
- Ship apps as mogrix self-extracting `.run` files. No second package format or obligatory package repository. The Y2 bundler is separate code from the IRIX one (section 7).
- POC || GTFO: no upstream feature proposal or outreach before a reproducible, demonstrated POC. Do not block independent development on upstream acceptance.

### Non-goals

No desktop environment, general-purpose compositor, multitasking shell, application store, arbitrary unadapted desktop application compatibility, separate replacement music player, or new audio mixing stack. Do not rewrite the existing Y2Linux or mogrix substrate. Do not redesign Reborn's playback engine. App sandboxing is a separate capability from bundling; never claim Flatpak-equivalent isolation.

## 2. Evidence and discovery gates

The investigation found documented precedents, not a demonstrated application host:

| Area | Evidence | Consequence |
|---|---|---|
| Graphics | Reborn already takes DRM master from a boot splash via readiness/release/presentation acknowledgments. Physical tests reported handoff on the order of 8–13 ms. | Direct KMS switching is plausible, but reversible handoff is not yet qualified. Not needed for the chosen design. |
| Video frames | Reborn already shows films by uploading RGBA frames up to 512×512 (`Renderer::video`, `crates/reborn-graphics/src/native.rs`; `app/reborn/src/video.rs`). | A 480×360 app frame can use the same path. Shared memory, input and process handling are the new parts. |
| Input | Reborn normalizes physical click wheel, navigation keys and PMIC power events, including press/release, repeats and acceleration. | Reuse the action router. |
| Playback | Reborn has separate decoder and output workers, independent of UI rendering. Existing screen-off playback is normal behavior. | Keep Reborn alive; never SIGSTOP the whole process. |
| Lifecycle | Existing Reborn supervision has bounded restart behavior and is integrated with system health. | Do not count an app failure as a Reborn crash or OTA boot failure. |
| Storage | Y2ROOT (~820 MiB) is replaced by OTA; Y2DATA (~800 MiB) is persistent; Y2MEDIA (~5.4 GiB) and SD are media storage. In the beta 9.3.71 image `/data` is rw,nosuid,nodev, so programs may run from it, and `/data/apps` is created at boot. Media storage and SD are noexec. | Install in `/data/apps`. |
| Import | Existing MTP and Wi-Fi sharing; radio firmware is imported from a transferred system.img. | Use existing file transport and import patterns. |
| Power | Existing shared activity lock and workload/power contracts gate suspend. | Reuse the current lease mechanism. |
| Updates | The updater reads its trusted keys and its channel address from `/etc/y2linux/update-trust.json` and `update-channel.json` in the system image. | Our own image can carry our own key and channel (section 8). |
| Upstream direction | Maintainer's Dec 8 statement endorses independent native ARM apps and developer documentation; plugin work is not on an active roadmap. | Do not depend on an official launcher or plugin API. |
| Security | Upstream's check on a player (2026-10-31) found no seccomp, LSM or cgroups, and only mount namespaces. Separate users, resource limits and `no_new_privs` work. Reborn runs as root. | Use what exists. There are no PID, user or network namespaces to rely on. |

The investigation reported Y2Linux beta 9.3.71 (baseline-324, Dec 19), ARMv7 hard-float Cortex-A7, Linux 6.18.56 and matching Buildroot toolchain. These are starting leads, not a permanent ABI. Resolve the actual public release, matching Reborn commit, toolchain/sysroot and package inventory before implementation. Some documentation is historical (including service names, Python availability and storage mount paths); current source and image win. Do not assume Python or a package manager on-device.

### Primary sources for agents

- Mogrix: https://github.com/unxmaal/mogrix
- Y2Linux: https://github.com/SchulzCode/Y2Linux
- Y2Reborn: https://github.com/SchulzCode/Y2Reborn
- Developer contract: https://github.com/SchulzCode/Y2Linux/blob/main/docs/developer/README.md
- Platform contract: https://github.com/SchulzCode/Y2Linux/blob/main/platform/CONTRACT.md
- Maintainer discussion: https://github.com/SchulzCode/Y2Reborn/issues/226
- Architecture: https://innioasis.app/post-install/schulzcode-y2reborn-docs-architecture-baseline-01.html
- Current Reborn state: https://innioasis.app/post-install/schulzcode-y2reborn-docs-current_reborn_state.html
- Physical input: https://innioasis.app/post-install/schulzcode-y2reborn-docs-architecture-reborn-input-audit.html
- Boot handoff: https://innioasis.app/post-install/schulzcode-y2reborn-docs-architecture-boot-handoff.html
- Physical display tests: https://innioasis.app/post-install/schulzcode-y2linux-docs-validation-y2-platform-v1-graphics.html
- Storage: https://innioasis.app/post-install/schulzcode-y2linux-docs-storage.html
- Earlier atomic app release design: https://innioasis.app/post-install/schulzcode-y2linux-docs-build-y2linux-production-v1-deployment.html
- Historical plugin/security investigation: https://innioasis.app/post-install/schulzcode-y2linux-docs-planning-plugins-plan.html

## 3. Architecture: two independently versioned layers

```text
        pinned pristine Reborn + matching Y2Linux SDK
                            |
                  mogrix transformation rules
                            |
                transformed Reborn build + tests
                            |
                    Reborn app host
        +-------------------+--------------------+
        |       existing audio / power / UI      |
        |           foreground app manager       |
        +-------------------+--------------------+
                            |
            versioned local app host interface
                            |
                 independent ARM application
                            ^
                 installed from mogrix .run
```

**Layer A: Host transformation recipe.** Defines the limited changes needed to register Apps, install bundles, supervise applications and present their content. Place substantive host implementation in small, separately testable modules/crates rather than generating large bodies of logic through source rewrites. Rules attach those modules at verified upstream seams. Prefer upstream APIs and existing module boundaries.

**Layer B: Y2 app bundles.** Existing Linux apps rebuilt as independent native binaries, with their dependencies, manifest and state. They reach the versioned application host interface through a shared SDL2 backend (section 5), not Reborn internals. Background services such as Syncthing can expose a wheel-driven control/status frontend without being foreground graphics applications at all. Service installation and persistence are later extensions, not prerequisites for the initial host POC.

Do not make every app a Reborn plugin or require recompiling Reborn for each package. No app code should execute in the Reborn process except the shared, trusted host implementation.

## 4. Rules-based upstream tracking

### Transform engine fixes (before any Reborn rules)

`mogrix transform` supports Rust, match counts and postconditions, but on 2026-12-22 it was not safe to build a release on:

- An AST rule naming a missing file, or containing an invalid query, prints "Postconditions: PASS" and exits 0. Both must fail.
- A missing tree-sitter library is only logged. It must fail too.
- A wrong match count exits 2, but only after the file has been changed. Check every rule before writing anything.
- It has no way to add new files. Add one for the host module, limited to paths inside the source tree.
- It has no tests. Add them for all of the above, and confirm `opencode-strip` and `patch-crates` still behave the same.

Keep hooks into Reborn few and small. `main_loop.rs` had 35 commits in November and 8 in December; `home.rs` had 2 and 0.

### Discovery and implementation

1. Inspect the existing mogrix rules engine, real rules schema, transformation idioms, test harness and release pipeline. Reuse those facilities; do not invent a second transformation language without evidence.
2. Pin a matched Y2Linux/Reborn release pair; retain commits, source archive hashes, toolchain identity and release assets.
3. Build pristine Reborn and run upstream tests as the behavioral baseline.
4. Identify exact insertion points for home-menu entries, action routing, main-loop foreground state, rendering, platform activity, startup and deployment. Candidate modules include `reborn-core`, `reborn-ui`, `reborn-graphics`, `reborn-platform`, `reborn-control` and `app/reborn`; verify names against selected source.
5. Express modifications via existing mogrix rules with explicit expected matches, preconditions and postconditions. Keep actual host code separately versioned. Do not rely on unverified line offsets or fuzzy silent replacements.
6. Emit transformed source and human-readable diff as build evidence. Never make hand-edits to generated source the source of truth.
7. Build and test the transformed tree with the exact upstream toolchain and config.
8. Repeat on a second compatible upstream revision to demonstrate rules-based adaptation, not merely one successful patch application.

### Failure and release policy

- If an insertion point disappears or becomes ambiguous, fail the build. A test failure is not a signal to loosen assertions or skip an upstream test.
- Prefer narrow semantic anchors or the engine's established robust matching over broad textual substitutions. Ensure one intended insertion, no duplicates, and deterministic clean-tree builds.
- Record which rules matched, match counts, pre/postconditions and any unmatched rules.
- Agents may propose recipe repairs against a new upstream version; repairs require code review and complete qualification, not automatic deployment of speculative changes.
- Maintain a release compatibility table: upstream pair/commits, recipe revision, host ABI version, SDK identity, tests, artifact hashes, hardware status. Keep a last-known-good build.
- Separate routine host transformation from application package releases. A changed Reborn commit must not require repackaging compatible apps.
- Put Y2 code in its own `mogrix/y2/`, `targets/y2/` and `tests/y2/`. Reuse mogrix CI and release conventions only where they fit.

### Upstream update CI flow

```text
discover candidate -> resolve matching release pair
  -> baseline build + tests
  -> transform using committed mogrix rules
  -> verify rules and expected source changes
  -> host tests + ARM/QEMU integration + upstream regression
  -> package + manifest + artifact checks
  -> hardware qualification where needed
  -> release eligible signed artifact
```

Treat upstream as an input, not a merge target. Generated patches may be exported for review or eventual upstream collaboration, but they are not the maintained product.

## 5. Foreground display and input architecture

### Chosen design: one surface, Reborn retains ownership

Reborn stays DRM master and retains its own event loop and physical input handling. The app is an independent child process. It publishes a single fullscreen pixel surface in shared memory and receives normalized input through a local IPC channel. The host presents the app surface with its existing graphics pipeline rather than transferring ownership of the panel.

- One 480×360 RGBA surface: 691,200 bytes (~675 KiB).
- Double-buffered: 1,382,400 bytes (~1.32 MiB).
- 30 FPS full-frame writes: ~20.7 MB/s; 60 FPS ~41.5 MB/s, before extra copies/uploads.
- These are calculations, not throughput measurements. Measure actual frame latency, CPU/GPU load and audio continuity.

Use a small versioned protocol: capability handshake, bounded buffer dimensions/stride/format, explicit frame-ready/buffer-release ownership, semantic input, close request, error and exit status. Unix sockets plus shared memory (or equivalent supported primitives) are candidates. Nonblocking bounded queues; reject invalid frames/messages. No trust in arbitrary app-provided pointers or lengths. Define synchronization and frame pacing so a hung child does not block the UI. No frame timer or polling when no app is active.

**SDL2 backend.** Existing apps reach the host through a small video and input backend for SDL2, bundled with each app. It is part of the POC, because it is what lets us port existing apps instead of writing new ones. It reports one 480×360 display, sends software-rendered frames to the host and turns host input into SDL events. No OpenGL in the first version. SDL 1.2 apps may work later through sdl12-compat. Avoid introducing a desktop compositor.

**Wheel mapping.** The wheel sends clicks, at most about one every 31 ms, never a position or a held key. The backend therefore has two modes:

| The app is in | Wheel | Select |
|---|---|---|
| Normal mode (menus) | Up / Down key taps | Enter |
| SDL relative mouse mode (play) | Left / right mouse movement, adjustable per click | Left mouse button |

SDL tells the backend when an app changes mode, so many apps should need no patch for this.

### Fallback: direct KMS app backend

Only if shared-surface rendering fails performance goals or a later workload needs actual GPU ownership, investigate the existing boot handoff protocol and explicit DRM master transitions. Require a confirmed first page flip, not merely success from modesetting. Release the application's DRM descriptors and resources before reacquiring and reinitializing Reborn rendering. Test crash/disconnect/timeouts and both panel variants if available. Do not assume reversible handoff works merely because boot handoff does.

The two backends need not both be implemented initially. Record actual evidence before switching approaches.

### Input policy

- Reuse normalized actions from Reborn's hardware input router.
- Route permitted foreground events to the active app. Define wheel deltas and short/long button semantics; verify actual user remappings.
- **Holding Power is the guaranteed way out.** It already opens Reborn's Quick Menu and cannot be remapped; add "Close App" there. Close politely, then force it after two seconds.
- Holding Back also closes the app, as a shortcut. It is not the guarantee, because owners can remap Back. No app may intercept either hold.
- The app gets the wheel, Select and short Back (sent as Escape). Play/Pause, Previous and Next keep controlling the music.
- A gesture must not leak a second short action on release.
- No direct app evdev access in the initial surface backend. Reborn remains authoritative for global volume, Bluetooth media controls, power, critical battery events and system workflows.

## 6. Application lifecycle and audio

Host state machine (names illustrative):

```text
Music -> Launching -> Foreground -> Stopping -> Music
            |             |             |
            +---- failure/crash/hang ---+
                         -> Recover -> Music
```

Only one foreground application at a time. Validate manifest and host ABI before process creation. Launch as a dedicated unprivileged user (the stock image has none, so ours adds it) with `no_new_privs`, resource limits and a narrow environment. Set `HOME` to the app's state directory. The trusted host owns UI state and reserved input. Reap child and clean up all associated processes, shared IPC, open resources and power activity leases, including abnormal exit; use bounded timeouts and kill escalation. Run the app in its own process group with a parent-death signal, so it cannot outlive Reborn; there are no cgroups or PID namespaces to do this. Avoid counting third-party process faults toward upstream Reborn restart or OTA failure budgets.

Music continues through existing audio workers. Keep their event/command path available. Do not pause the entire Reborn process or let foreground rendering block playback/runtime maintenance. Start with silent applications; independent ALSA mixing is not established and is out of scope. The SDL2 backend gives apps no sound device.

**Left idle:** after one minute without input, dim the screen; after five, close the app and return to Reborn. Tune both on a player. A short Power press sleeps the player as usual, and the app is stopped from drawing while the screen is off.

Honor existing activity locks/workload leases and suspend policy while an application is active. On shutdown, OTA/recovery operation or critical battery, request orderly app shutdown with a bounded fallback. Save data atomically. Reuse existing platform contracts; do not invent a parallel suspend manager. Measure idle behavior and ensure no new periodic work with no app foregrounded.

## 7. On-device installation and persistence

### Owner experience

Apps is a normal Reborn Home item, with installed applications and actions for install/update/remove. Show package name, version, install result, available space and clear errors. Allow confirmation/cancellation with the wheel and buttons. Discover incoming completed .run files on existing MTP/Wi-Fi-visible storage or SD. Do not auto-execute on file appearance. No typing required.

### The Y2 bundle

Do not reuse `mogrix/bundle.py`: it hardcodes IRIX paths, has no payload checksum and has no tests. The Y2 bundler is new code: `uv run mogrix y2 bundle <app>`.

- **Recipe:** name, version, pinned source with SHA-256, build steps, patches, manifest fields and license files.
- **Libraries:** use the firmware's glibc. Bundle everything else the app needs. Fail the build for a file that isn't ARM hard-float or needs an unlisted library.
- **File:** a POSIX `sh` stub, a signed manifest and one payload archive, at offsets Reborn can read without running the stub.

**Installing from the Apps menu never runs the script.** Reborn is root, so it checks the mogrix signature and payload hash, then unpacks the payload itself. The stub is only for developers on the command line. noexec source media is a transport, not an execution location; never remount it executable.

```text
/data/apps/
  lbreakouthd/
    1.2.4-<build>/     program, libraries, data, licenses, app.json
    current -> 1.2.4-<build>
  state/lbreakouthd/   settings and high scores, kept on removal unless the owner chooses otherwise
```

Do not use the name `y2player`; upstream reserves it. Require release-specific binary directories, independent mutable state, atomic activation, failure recovery and removal with an explicit data-retention choice. Use the platform's documented free-space admission logic (historically 96 MiB normal allocation reserve, 32 MiB state reserve; verify actual values). Account for staged and rollback copies and OTA needs. Reject interrupted/incomplete transfers, malformed archives, path traversal, unsafe links, special files, incompatible architecture/ABI, duplicate identities and out-of-space conditions.

Trust model: a .run is executable code. Verify a trusted producer/signature and authenticated metadata/payload before privileged installation; a self-reported hash alone is not authentication. Prefer trusted, bounded extraction and minimal privileged operations over arbitrary root script execution. Launch application payloads unprivileged, avoid direct access to privileged sockets/devices, use available kernel isolation/limits and document residual risk. Never describe this as a robust general sandbox without qualifying it.

## 8. Firmware integration and OTA

Rules-driven regeneration solves upstream source drift; it does **not** magically persist modifications on a stock OTA. Treat deployment as a separate release-engineering workstream.

1. For early authorized device tests, investigate a temporary bind mount or supported development replacement of the Reborn binary plus rollback. Upstream has used temporary executable replacement during development; confirm exact method against current source. Do not make this the owner-facing installation flow.
2. Keep app payloads, state and registry on Y2DATA; do not repartition or write unrelated firmware.
3. **Working choice, owner to confirm: publish our own Y2Linux image.** It contains the transformed Reborn, the app user, our update key and our update channel. The player is flashed once from a computer, then updates over Wi-Fi with its data kept. It is no longer offered stock updates, so they cannot remove Apps.
   - **Cost:** we build, sign, test and host a full firmware image for every upstream release we follow, and owners wait for us to do it, including for fixes.
   - Keep the signature, sequence, health-check and rollback checks. Use our own key and channel, and label the image unofficial.
   - Confirm that switching back to stock works and what it erases before anyone else installs it.
4. If the owner decides against this, use a `.run` that replaces only Reborn over SSH. Every stock update then removes Apps until someone reinstalls it from a computer, so the no-computer requirement is not met.
5. Until our update channel is tested on a player, explicitly warn that installing stock OTA removes the host even though packages persist. Never silently report that apps remain launchable after such an update.
6. Test upgrade from a previous transformed build, rollback after failure, and restoration of the host after an approved stock upgrade without destroying app data. Distinguish supported OTA from a first-install/factory-reset procedure that can erase Y2DATA.
7. Preserve upstream functionality, including services with private upstream credentials (e.g. Last.fm); our build needs its own Last.fm API key, or Last.fm will be unavailable. Never copy the key from an upstream image.

Long-term, an upstream neutral application-host hook would reduce the deployment burden, but is not a dependency. The maintainer's plugin proposal is no longer active. After POC, present measured results if the owner wishes.

## 9. First app: LBreakoutHD

LBreakoutHD 1.2.4 (2026-09-05) is a maintained C++/SDL2 brick breaker, GPLv3, from https://lgames.sourceforge.io/. Source archive SHA-256: `4732c3852ba0030fecca65689591ac582c86af46b1a21b274640ffc6cd8fc826`.

**Why it fits** (read from its source; not yet built or run)

- Play needs only left/right movement and one button. It can read relative mouse movement, so wheel clicks can nudge the paddle.
- Its menus work with Up, Down, Enter and Escape.
- It includes a 4:3 "Classic" theme. At 480×360 the 16×24 grid gives exact 30×15-pixel bricks.
- It is small: about 8,000 lines plus its game library, and 10 MB unpacked. It is also a real packaging test, with SDL2, SDL2_image, SDL2_ttf and SDL2_mixer.

**What the port must change**

| Problem | Change |
|---|---|
| Asks for an accelerated renderer | Select SDL's software renderer |
| Defaults to the 16:9 theme and absolute mouse | Ship a default config: Classic theme, fullscreen, relative motion, sound off |
| "Quit Game? y/n" needs a keyboard | Select means yes, Back means no |
| Pause, warp and restart use letter keys | Put Pause in the Back prompt; leave the others out at first |
| Level editor, key setup and window size make no sense here | Hide those menu items |
| Default player name is "Michael" | Use "Player" |

Changes to the game are mogrix rules or patches in its recipe. The bundle includes license texts, and we publish the matching source and changes as GPLv3 requires.

**Unknown until tried**

- Are the text and power-up icons readable at this size?
- Does paddle movement feel good with wheel clicks?
- Is software drawing fast enough on the Y2 while music plays?

If LBreakoutHD fails on one of these, try LBreakout2 next: older, SDL 1.2, also 4:3. For a slower game, consider Flood or Same Game from Simon Tatham's Portable Puzzle Collection. Those need a new display front end and four-way movement, so they are not first.

## 10. Delivery sequence and TDD gates

Each phase ends in something that can be shown. Write failing tests first.

### Phase 0: foundations

- [ ] Fix and test the transform engine (section 4).
- [ ] Pin the matching Y2Linux and Reborn releases. Build unmodified Reborn and run its tests. Y2Linux asks for about 15 GB; `/mnt/build` had 63 GB free on 2026-12-22.
- [ ] Run the existing mogrix tests and keep the result. One SRPM test already fails: `test_convert_srpm_copies_compat_sources`.
- [ ] Build LBreakoutHD on the desktop and run it at 480×360 using only wheel-style input. **Answer the first two unknowns above before doing more work on it.**

### Phase 1: first demo

- [ ] Write the host protocol, the SDL2 backend and a minimal host for desktop testing.
- [ ] Build a tiny test program that can draw, crash, freeze and send bad messages. It is a test tool, not an app.
- [ ] Add the Reborn rules and host module: an Apps item on Home, launch, frames, input, Close App, and recovery from a crash or freeze.
- [ ] Write the Y2 bundler and package LBreakoutHD for ARM.
- [ ] Demonstrate in host tests: start the game, play with music running, quit, crash and freeze, always returning to Reborn.

### Phase 2: on a player (December 25 or later, with the owner's explicit permission)

Use one designated player, not every gift device. Keep the stock firmware package and a known recovery route. Never write another player's calibration data. SSH is fine at this stage.

- [ ] Show that the game is visible, and the wheel and buttons respond.
- [ ] Play with music running through track changes, volume changes and Bluetooth if set up. Listen for and measure dropouts.
- [ ] Measure frame rate, CPU and memory. Answer the third unknown.
- [ ] Force a crash and a freeze. Both must return to Reborn without a restart.
- [ ] Test sleep and wake, being left idle, low battery, and restarting the player.
- [ ] Compare idle battery use and playback with stock Reborn, with no app running.
- [ ] Film it.

### Phase 3: no computer needed

- [ ] Install, update and remove apps from the Apps menu, with signature checks and confirmation.
- [ ] Test bad archives, untrusted signatures, wrong versions, interrupted installs and low space. The previous version must survive.
- [ ] Build our Y2Linux image and update channel, if confirmed (section 8). Test an update, a failed update and going back to stock.
- [ ] Apply the rules to a second Reborn release.
- [ ] Run 100 launch and exit cycles without leaked processes or memory.

### Phase 4: publish and add apps

- [ ] Publish the bundle, source and instructions on the mogrix website, with owner approval.
- [ ] Port more existing apps that suit the wheel, preferably ones the SDL2 backend already supports.
- [ ] Consider Syncthing later, as a background service with a small status screen.
- [ ] Show the maintainer the measured demo if the owner wishes.

## 11. Acceptance tests and evidence

| Contract | Required evidence |
|---|---|
| Source regeneration | Clean reproducible transform; exact expected rule matches; second upstream revision; generated diff and build metadata |
| IRIX untouched | Existing mogrix IRIX tests pass |
| Stock behaviors preserved | Matched upstream tests pass unchanged; music, browsing, settings, power, transfer and health contracts remain usable |
| User installation | .run import, verification and installation using wheel only; no SSH/CLI |
| Rendering/input | LBreakoutHD visible and playable on a player, wheel response, reliable escape; measured cadence |
| Playback | Active music and track transitions while app displays and exits; measure underruns against baseline |
| Fault containment | Crash/hang/malformed protocol terminates only app; Close App from the held-Power menu works; no reboot, leaked child or stuck display |
| Lifecycle | 100-cycle automated test, bounded device cycles, stable resources, no unnecessary idle polling |
| Data | Atomic update failure preserves previous release and saved state; removal behaves as requested |
| OTA | App payload/state survive supported OTA; host activation/restoration and rollback demonstrated before seamless-update claims |
| Power | Paired measurements with documented conditions and uncertainty; no unacceptable idle regression; active-game power reported separately |
| Security | Trusted artifact checks, unprivileged execution and tested denial of unsafe install paths; limitations documented |

Agree quantitative performance and idle-power tolerances before declaring success, based on baseline measurements and instrument resolution. Do not claim hardware parity based on QEMU. Mark every result PASS, FAIL, BLOCKED or NOT RUN and distinguish host, ARM emulation and physical evidence.

## 12. Work boundaries and handoff

Parallel agent work can proceed along distinct seams: (a) source transformation/build, (b) display/input/lifecycle, (c) package import/storage and deployment, (d) test/qualification. Coordinate the shared protocol and fixture format first. Avoid duplicate source changes and assign integration ownership. Follow repository instructions, small reviewed commits and existing test conventions.

Deliver:
- committed rules, host source modules, protocol documentation/versioning and test fixtures;
- the SDL2 backend, test program, LBreakoutHD recipe and generated .run with verified hashes;
- reproducible clean-source transformation/build commands and matching toolchain manifest;
- compatibility and qualification matrix;
- generated diff for auditing rather than ongoing patch maintenance;
- explicit OTA limitations and recovery procedure;
- physical test evidence once authorized.

The agent is to implement and test, not write another speculative feasibility study. Unknowns become experiments or blockers with evidence, not recurring objections to the explicitly chosen product requirements.

## 13. Needed from the owner

| Question | Blocks |
|---|---|
| Will we publish our own Y2Linux images? The plan assumes yes. | Phase 3 |
| Which player can be used, and when? | Phase 2 |
| Where are the website source and upload process? | Phase 4 |
