# Seeing what is near from an app

An app can be told which Wi-Fi access points and Bluetooth devices the player hears, and
how strong. Write one or both in its manifest (in a recipe: `near` under `app`):

    "near": ["wifi", "bluetooth"]

The owner is told before the install: "Can see Wi-Fi and Bluetooth devices near you." An
older player does not know the field and refuses the app.

The app then starts with one more open socket. **`MOGRIX_NEAR_FD` has its number.** Always
read it from there. The socket is of the kind `SOCK_SEQPACKET`: one message for each `send`
and `recv`, and a message is one JSON object of at most 64 KiB.

## Asking

    {"search":"wifi"}    {"search":"bluetooth"}    {"search":"off"}
    {"light":true}       {"light":false}

- One search runs at a time. Asking for the other ends the first. The same again changes
  nothing and is not answered.
- Of several messages sent at once, only the last search and the last light count.
- `light` keeps the screen lit, for at most 5 minutes from the last key or turn of the wheel.
  There is no answer if it is held.
- Anything else closes the socket, and search and light end. So does not reading for
  2 seconds. The app itself goes on.

## Answers

    {"search":"wifi","on":true}
    {"search":"wifi","on":false,"why":"radio_off"}
    {"light":false,"why":"time"}

| why | meaning |
|---|---|
| `off` | the app said so, or asked for the other search |
| `radio_off` | the owner has switched the radio off |
| `bluetooth_sound` | Bluetooth sound plays; both radios share one antenna |
| `connecting` | the player connects to something; **`on: true` follows by itself** |
| `not_allowed` | it is not in the manifest |
| `hidden` | the screen is dark, or the app is not in front |
| `time`, `battery` | only for the light: 5 minutes are over, or the battery is low |
| `failed` | it did not work |

Take a word that you do not know for `off`. After `on: false` nothing begins again by itself,
except after `connecting`. Ask again, at most every 5 seconds: a refusal costs nothing.

## The list

    {"near":"wifi","list":[{"id":3,"name":"Home","dbm":-52,"age":0,"band":5,"channel":36}]}
    {"near":"bluetooth","list":[{"id":9,"name":"Speaker","dbm":-70,"age":4}]}

- It is always the whole list, the strongest first, at most 128. Wi-Fi comes about every
  4 seconds, Bluetooth at most once a second.
- `id` stands for one sender: an access point, not a network's name. It stays the same until
  the app ends and is given to no other. The next run numbers anew. A phone that changes its
  own address, about every quarter of an hour, comes back as a new one.
- `age` is in whole seconds since it was heard. After 60 seconds of silence it goes from the
  list, and has the same `id` if it is heard again.
- One round of Bluetooth takes about 11 seconds, even for a device close by. Call one lost
  after 25 seconds, and an access point after 12.
- `name` may be empty. `band` and `channel` are missing if they are not known.
- `dbm` is what the radio says and jumps about: smooth it.
- An app that takes turns between both keeps the rows of the resting one itself. Ids and ages
  go on meanwhile.
