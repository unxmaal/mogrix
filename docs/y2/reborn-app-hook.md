# What running apps needs from Reborn

2026-12-24. For the design of an app hook in Reborn, before sound and queue are split from the screen (item 9 of the
reorg plan). Taken from our rules on Reborn 84d58ab9. Nothing here has been sent to upstream.

**Size today:** 33 existing files changed (30 without Cargo files and tests), a few lines each. The rest is new files:
the crate `mogrix-apphost`, `app_manager.rs`, `app_input.rs`, `app_installer.rs`, `app_sound.rs`, `ui_mogrix_apps.rs`.
A hook can replace most changes to existing files. It does not replace the new files.

**The idea:** Reborn learns one thing, "a guest has the screen and perhaps the sound". It needs no knowledge of bundles.

| Purpose | What our rules do now | Hook that would replace it | Files |
|---|---|---|---|
| Start and exit | One object in `Runtime`. A call in every pass, a call at shutdown that waits until the app has saved and ended | A guest object with `pass(now)`, `wait() -> (deadline, file descriptors)` and `shut_down(powering_off)` | main.rs, main_loop.rs |
| Input | The guest gets each button and wheel event before the action router, also remote-control requests and Next/Previous. It is told when input is reset | `input(event) -> taken or not`, asked first; `input_reset()` | main_loop.rs, idle.rs, ui_state.rs |
| Screen | Two screens. The app's picture (480x360 RGBA, shared memory) replaces the page; the quick menu, volume and dialogs stay on top. No slide when it comes or goes. Told when hidden or when the picture was lost (video, sleep) | A kind of screen that brings its own picture, the same in every skin, without transitions; `visible(bool)`, `picture_lost()` | screens.rs, drawing.rs, skin/mod.rs, video.rs, sleep.rs, core/screens.rs |
| Sound | Music cannot start while a guest holds the sound; Reborn's player plays the guest's pipe through its equaliser and output with a short queue; released on sleep, output change and unplugging | One owner of the output at a time, with a reason for refusing others; a source "PCM from a pipe" with its own queue length; `release()` that says when it is done | playback.rs, transport.rs, audio.rs, effects.rs, media.c, native.rs |
| Sleep and idle | "A guest can be heard" is added by hand wherever Reborn asks if music plays: sleep, idle, Wi-Fi, headset pause, sleep timer | One list of reasons to stay awake that anything can add to, and one list of parties to ask before sleep. Item 1 needs the same | idle.rs, sleep.rs, sleep_timer.rs, effects/platform.rs |
| Menus | An Apps row in Home, an Apps page, its context menu, Close App in the quick menu (tiles laid out by count), no settings pages over a guest | Rows added to Home and the quick menu by a provider; a page provider; a quick menu that lays out any number of tiles | pages.rs, navigation.rs, rows.rs, quick_menu.rs, views_quick.rs, context_menus.rs, up_next.rs, actions.rs |

## What no hook replaces

- The launcher (own user, limits, process group), the host protocol, bundle signatures, installing and removing.
  They can stay a separate crate.
- Two small changes in FFmpeg use, so that a paused app is heard to its last sample (`media.c`). They belong to the pipe source.

## What must be settled first

1. **Item 11 breaks app start as it is.** Reborn starts apps as user 990 and gives them their data folder. That needs
   root. Without root, a small privileged launcher (or the platform) must do it.
2. **Item 9 decides where the guest lives.** If sound and screen become separate processes, a guest's sound pipe goes to one and
   its picture and buttons to the other. "Who may be heard" must then be decided in the sound part.
3. **Item 10:** a guest must be asked before sleep and power-off, so the live connection needs a "prepare" step with a time limit.
4. **Upstream's old plan says no to this kind of app.** `docs/planning/PLUGINS-PLAN.md` decides that plugins with
   code are WebAssembly only, never native, never draw and never touch sound. Our apps are native, draw the whole screen
   and make sound. The plan is marked as historical and off the roadmap, so it may be open again, but only its
   owner can say. A hook for "a guest has the screen" is separate from plugins and should be offered as such.

## Order we suggest

1. Reasons to stay awake, and parties to ask before sleep (with item 1). Useful to Reborn without any app.
2. One owner of the sound output (first part of item 9). Radio and video could use it too.
3. The guest screen with input.
4. Row providers for the menus.

Steps 1 and 2 stand on their own, so they can go upstream first. After each step we drop the matching rules and run our tests on it.
Our tests can move along: about 70 % of our new lines (17,100 of 24,600) are tests, and `mogrix-testapp` is a small guest for them.

## Review of the first drafts (2026-12-24)

The session that leads the reorg plan sent drafts of "reasons to stay awake" (a) and "one owner of the output" (b). Our answers:

- (a) needs a third case beside sleep and power-off: only Reborn ends (500 ms). Parties prepare side by side, with one common deadline.
- After a sleep, also a refused one, a guest stays quiet until the next key.
- (b) must tell the right to be heard (as long as the app is open) from the open device (closed 2 s after the last sound).
- Music cannot take the output from a guest, even if Play is pressed. This is the owner's decision.
- Not covered by either: lost headphones, output changes, the sleep timer, Wi-Fi for a streaming guest, headset buttons.
- A gap of ours: installing an app does not keep the player awake.
