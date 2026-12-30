# Porting to Y2Linux

Y2Linux is Linux for the Innioasis Y2, a music player with a 480x360 screen, a
wheel and five buttons. Mogrix builds apps for it that install on the player
itself, from its Apps screen.

None of the IRIX rules apply here: no Fedora, no SRPMs, no RPMs, no
`rules/packages/`, no `compat/`, no `patches/`. What is shared is the engine that
applies `transform.yaml` (`mogrix/source_transform.py`).

## Where things are

| What | Where |
|---|---|
| An app or library | `targets/y2/<name>/` |
| The commands' code | `mogrix/y2/` |
| Tests | `tests/y2/` |
| The host that starts and installs apps (Rust) | `targets/y2/apphost/` |
| Our changes to Reborn, the player's own program | `targets/y2/reborn/` |
| The ARM compiler, by address and checksum | `targets/y2/toolchain.yaml` |
| Downloads, builds, finished bundles | `/mnt/build/y2` |

A folder in `targets/y2/` has:

- `recipe.yaml`: where the source is, how it is built, what the app is called.
- `transform.yaml`: our changes to the source. Only if there are any.
- `files/`: new source files, C included, which `transform.yaml` adds.

**Every fix goes into one of these.** A change made by hand in an unpacked source
is lost with the next build.

## Will it work on the player?

Ask this first. A good candidate:

- works with a wheel, Select and Back. There is no keyboard, pointer or touch.
  Play, Next and Previous belong to the music, unless the app has sound.
- can be read on 480x360, from an arm's length.
- draws in software: there is no OpenGL, X11 or Wayland for apps.
- needs nothing outside its own folder but glibc and the few libraries that the
  player has. The rest goes into the bundle.
- lets you redistribute it.

## The recipe

```yaml
name: example                 # the folder's name
version: "1.2.0"
source: https://example.org/example-1.2.0.tar.gz
sha256: <64 digits>
licenses: [COPYING]           # files in the source; the build fails without them
needs: [sdl2, sdl2_ttf]       # other folders in targets/y2, built first
steps:                        # shell scripts, run in the unpacked source
  - |
    if [ "$TARGET" = arm ]; then set -- --host="$HOST"; fi
    ./configure "$@" --prefix="$PREFIX"
  - make -j "$JOBS"
  - make install
app:                          # leave this out for a library
  id: example                 # stays the same for ever: saved data hangs on it
  name: Example               # as the Apps screen shows it
  exec: bin/example           # below $PREFIX
```

- The steps get `CC`, `CXX`, `CFLAGS`, `CXXFLAGS`, `HOST`, `PREFIX`, `JOBS`,
  `STAGE` and `TARGET` (`host` or `arm`), and for ARM also `LDFLAGS`, `AR`,
  `STRIP`, `CMAKE_ARGS` and others: see `environment()` in
  `mogrix/y2/toolchain.py`. Use them; never write a compiler's name.
- `CFLAGS` is set, which turns off configure's own `-O2`. Add it yourself.
- `private:NAME.tar.gz` as the source is a file in `/mnt/build/y2/private-src`.
  It is never downloaded, and never given out.

More for the app, all optional:

| Field | Gives the app |
|---|---|
| `sound: true` | A pipe for sound, `MOGRIX_SOUND_FD`: 16 bit, stereo, 44100 Hz. Reborn plays it. Also Play, Next and Previous. |
| `key_file: some_name` | A file that the owner copies to Internal Storage, such as a login key, in `HOME`. No dot in the name. |
| `opens: {folder: Books, types: [epub, txt]}` | One file that the owner picks from a list, open for reading: `MOGRIX_DOCUMENT_FD`, `MOGRIX_DOCUMENT_NAME`. |
| `reads: sd` | The files on the SD card, read-only, asked for over a socket: [Reading the SD card](../../docs/y2/app-files.md). |
| `network: true` | The network. An app with a `key_file` has it without asking. Any other gets "permission denied" for a socket. No app can make a local socket (`AF_UNIX`), so none reaches D-Bus or another service of the system; `socketpair` works, but not with `SOCK_DGRAM`. |

Each app runs as a user of its own and cannot read what another has saved. It gets
"operation not permitted" for what no app needs, such as `ptrace` and `mount`: the list
is in `targets/y2/apphost/src/filter.rs`.

Internal Storage may be full, or read-only after a fault. An app that has run before
starts all the same, so it must bear that a save fails: say so, or go on, but do not end.

The player refuses a bundle with a field that its image does not know yet, so an
app with a new field needs a new image first.

## The changes

```yaml
project: example
add_files:
  - from: files
    to: mogrix                # then in the source as mogrix/...
remove_blocks:
  - file: src/menu.c
    start: add_item("Network game"
    end: add_separator();
    expected_count: 1
text_replacements:
  - file: src/main.c
    match: |2
          SDL_Init(SDL_INIT_EVERYTHING);
    replace: |2
          SDL_Init(SDL_INIT_VIDEO);
    expected_count: 1
```

They are applied in this order: `delete_files`, `add_files`, `remove_blocks`,
`ast_transforms`, `text_replacements`. All of them fit, or the build fails and
nothing is changed. So a new version of the source can't lose a change silently.

- Always give `expected_count`.
- Match as little as is unique, so that later versions still fit.
- Anything longer than a few lines goes into a file in `files/`.

## What an app must do

An app that uses our SDL2 (`needs: [sdl2]`) gets most of this for free. The wheel
comes as Up and Down, Select as Return, Back as Escape, and the music buttons as
the audio keys.

- Say HELLO within 5 seconds of the start. The player's own work before that, as when it gives
  what the app has saved to its user, does not count.
- Exit within 2 seconds when told to close (`SDL_QUIT`). It is killed after that,
  so save early, not only at the end.
- Leave with Back from its first screen.
- Rest while it is hidden, and use no processor time when nothing happens. The
  battery is small.
- Write only below `HOME`. Its own files are in `MOGRIX_APP_DIR`, read-only.
- Never open a sound device or the screen.

Apps run as a user of their own. They can't read the music, or the SD card, except
for what they are handed.

## Steps

Work test first: a commit with tests that fail, then one that makes them pass.

1. Write the recipe and build it for this computer:

   ```sh
   uv run mogrix y2 build example
   ```
2. Try it. `play` shows it in a web browser, with the wheel and the buttons:

   ```sh
   uv run mogrix y2 play example
   ```
3. Write tests in `tests/y2/test_example.py`. `HostSim` (`mogrix/y2/hostsim.py`)
   starts the app as the player does, turns the wheel, presses the buttons and
   gives back the picture. `tests/y2/test_puzzles.py` is a good start.
4. Make the changes it needs in `transform.yaml` and `files/`.
5. Build it for the player. The compiler is fetched once:

   ```sh
   uv run mogrix y2 toolchain
   uv run mogrix y2 build example --target arm
   ```
   `qemu-arm` can run the result; see `tests/y2/test_lbreakouthd_arm.py`.
6. Make the bundle. `MOGRIX_Y2_KEY` names the file with the signing key, and the
   player installs only what is signed with the key that its image knows:

   ```sh
   MOGRIX_Y2_KEY=/path/to/key.pem uv run mogrix y2 bundle example --target arm
   ```
   This fails if a program needs a library that is neither in the bundle nor on
   the player.
7. Copy the `.run` file into the folder **Apps** in Internal Storage, and install
   it from **Apps** on the player.

**Raise `version` for every bundle that goes to a player.** The Apps screen offers
an update only if the version differs. `tools/y2/check_versions.py OLD NEW` checks
two folders of bundles.

The builds of different working copies share `/mnt/build/y2/prefix`. Set
`Y2_PREFIX` to a folder of your own when two are worked on at the same time.

## Examples

| Example | Shows |
|---|---|
| `lbreakouthd` | A game with autoconf and data files; menus that make no sense here taken out |
| `puzzles` | A new front end for existing game code |
| `sdl_reader` | A program whose settings are kept and whose page view is new; `opens` |
| `rockbox_*` | Plugins of another system, each as an app |
| `sdl2` | A library with a driver of our own for this player |
| `news`, `session`, `spotify` | Our own Rust programs, only built and packaged here |

## Changing Reborn

`targets/y2/reborn/` is the same thing for the player's own program:
`pin.yaml` names the commit, `transform.yaml` and `files/` hold the changes, and
`uv run mogrix y2 reborn` applies them. It is part of the system image, so a change
reaches a player only with a new image. An app never needs one, unless it uses a
field that is new.
