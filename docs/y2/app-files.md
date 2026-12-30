# Reading the SD card from an app

An app can list the folders on the SD card and open the files, to read only. Write
this line in its manifest (in a recipe: `reads: sd` under `app`). Nothing but `"sd"`
is valid.

    "reads": "sd"

The app then starts with one more open socket. **`MOGRIX_FILES_FD` has its number.**
Always read it from there: it is 5, 6 or 7, depending on what else the app has. With
sound and no document it is 6. Without the line there is no socket and no variable.

## Asking

The socket is of the kind `SOCK_SEQPACKET`: one message for each `send` and `recv`.
A message is one JSON object of at most 64 KiB. Give each request a number `n`; the
answer has the same one. Ask one thing at a time. Read your answers: if one cannot
be delivered for 2 seconds, the socket is closed, and the app goes on without it.

**Which card is there?** `null` means none. The id stays the same for a card, also
after a restart. Keep it if you want to know a card again.

    {"n":1,"ask":"card"}
    {"n":1,"card":"2876a4e988634af87ba5d0736f85bb38"}

**What is in a folder?** `""` is the top of the card.

    {"n":2,"ask":"list","card":"ID","path":"FOLDER01","after":""}
    {"n":2,"entries":[{"name":"A.WAV","kind":"file","size":1234,"modified":1700000000}],"more":false}

`kind` is `dir` or `file`, `size` is in bytes (0 for a folder), `modified` in seconds
since 1970. The list is ordered by the bytes of the names. If `more` is true, ask
again with the last name you got as `after`. `left_out` counts what is never listed:
names that are not UTF-8, links and the like. It is missing if there are none.

The folder `Voice Memos` at the top of the card holds what the owner recorded. It is never
listed or counted, and asking for it or anything in it is `not_found`.

**Open a file.** The answer brings an open file with it (`SCM_RIGHTS`, so use
`recvmsg`). It is yours: read it, seek in it, close it. It can be larger than 4 GiB,
so use 64-bit offsets. An app can have 256 files open, all its others included.

    {"n":3,"ask":"open","card":"ID","path":"FOLDER01/A.WAV"}
    {"n":3,"open":true}

A path has at most 8 parts with `/` between them: no `/` at either end, no empty part,
no `.` and no `..`. Links are never followed.

## If it does not work

    {"n":3,"error":"not_found"}

| error | meaning |
|---|---|
| `no_card` | there is no card, or it is about to go |
| `other_card` | another card is there than the one you named |
| `not_found` | nothing has that path |
| `not_a_file`, `not_a_folder` | it is something else |
| `too_many` | too many files are open; close some |
| `bad_request` | the request is not as described here; `n` is 0 if it had none |
| `io` | the card could not be read |

## When the card comes and goes

These messages come by themselves, also between a request and its answer. They have
`tell` and no `n`.

- `{"tell":"card_going"}`: the card is about to be lent to a computer or repaired.
  **Close every file from it, then send `{"tell":"card_released"}`.** You have 2
  seconds. If you do not answer, the player closes your app. If you have opened no
  file since the start or since your last `card_released`, you need not answer.
- `{"tell":"card_gone"}`: the card was pulled out. Reading its files fails from now
  on. Close them and send `card_released` here too, or the player still counts them
  as open when the next card goes. The app stays open.
- `{"tell":"card_here"}`: there is a card. It is told for every card that comes, also
  if there was none when the app started. Ask for its id: it may be another one.

Send `card_released` only when all files are closed. One that is still open can keep
the card from being lent. Pass over messages and fields that you do not know.

## Trying it on Linux

    cargo build --manifest-path targets/y2/apphost/Cargo.toml

`HostSim` then plays the player, with a folder as the card:

    with HostSim([program], home, reads=True, card=folder) as sim:
        sim.lend_card()          # card_going; the app is closed if it keeps a file
        sim.insert_card(folder)  # card_here
        sim.pull_card()          # card_gone

`mogrix-testapp reads` is a small app that does all of this. Its code is in
`targets/y2/apphost/src/bin/mogrix-testapp.rs`.
