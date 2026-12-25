# Frontend integration: launching from outside Photon, and launcher files

Issue #205. Frontends such as ES-DE and Pegasus list games as files and run a command on the one
picked. Photon needs three things for that: a command line that starts a game, a link that does the
same, and one file per game to list.

## What a request carries

One request, whatever brings it (`shells/photon/src/launch_link.rs`):

- `app_id`: the Quasar app id, a UUID in its 36-character hyphenated form.
- `server` (optional): the id of a saved server. It is the random UUID this device gave the entry
  when it was saved. It is not a name (a new entry's name is its address) and never an address.

| Form | Example |
|---|---|
| Command line | `Photon --launch <app-id> [--server <saved-server-id>]` |
| Launcher file | `Photon --launch-file <path>`, a file whose only line is the link below |
| Link | `photon://launch/<app-id>` or `photon://launch/<app-id>?server=<saved-server-id>` |

`--server` exists because several servers can be saved, while Photon opens only the one used last.
Without it the request goes to the server that is open or being opened.

## Security rules

Any web page or program can open a link, so a link may do only what a click on a tile does.

1. It carries ids only: no address, token, credential, launch option or path. Anything else in it
   (another host, extra path segments, other or repeated query keys, a fragment, percent-encoding)
   refuses the whole request.
2. Ids are checked for length and characters before use. Links over 128 bytes and launcher files
   over 256 bytes are refused.
3. It acts only on a server that is already saved and signed in. It never adds a server, accepts a
   certificate, or signs in with anything but the stored sign-in.
4. It launches through `AppModel::tile_play`, the path of a tile's Play: the launch guard (one
   launch out at a time, none over a session), then core's `Press`. The loader shows at once and
   Cancel works.
5. Refusals (malformed, unknown app or server, signed out, launch out, session on screen) show a
   message and change nothing.
6. `launch` is the only verb. Signing out, settings and ending a session are not reachable.
7. Only validated ids are logged, never the link, the file's path or its contents.

A request naming another saved server switches to it, as picking it in the list does. Server ids
are random and local, so a web page cannot guess one.
If that server's stored sign-in no longer works, its sign-in screen shows with the message.

## Signed out, or still starting

- **Opening or restoring a saved sign-in, or loading the library:** the request is held, since this
  is every cold start from a frontend. It is dropped with a message after 60 seconds, so a game
  never starts long after it was asked for.
- **Signed out:** refused, with a message on the sign-in, server list or add-server screen. It is
  not kept for after the sign-in: the person may sign in much later, or as someone else.
- **Another request already held:** the first one wins, as with the launch guard.

The message is a toast on the signed-in pages, a line on the sign-in and server screens, and a
timed banner over a playing stream. While the launch loader covers the window it waits, and shows
once the loader goes.

A bad command line prints to standard error and exits with code 2 without opening a window, so the
frontend sees a failed command.

## Photon already running

There is no single-instance lock today: running the binary inside `Photon.app` twice gives two
Photons. macOS itself delivers a *link* to the running app. So with `--launch` or `--launch-file`,
Photon first looks for another running process with its bundle id. If there is one, it passes the
link to that app with `/usr/bin/open` and exits; if that fails it says so and exits with code 1.
Otherwise it starts normally and holds the request. Limits:

- Starting Photon twice without a launch request still opens two, as before.
- Two launch commands run at the same instant with no Photon open can both start one.
- An unbundled build (`cargo run`) has no bundle id, so it never hands over.

## Registration

- **macOS:** `CFBundleURLTypes` in `shells/photon/macos/Info.plist`, which
  `scripts/build/photon-macos-app.sh` copies into the bundle. GPUI's `on_open_urls` receives the
  links; it is set before the app runs, because a link that starts Photon arrives during start-up.
- **Linux and Windows:** later. Parsing, holding and refusing are portable. Linux still needs the
  arguments read in its `main`, a `.desktop` file with `x-scheme-handler/photon`, and its own
  hand-over to a running Photon.

## Export

"Export launcher files" asks for a folder and writes one `<title>.photon` per app in the library.
Each holds one line, the link with the saved server's id. One neutral format was chosen because
both frontends list files by extension and pass the path to a command:

```
ES-DE    <extension>.photon</extension>
         <command>/Applications/Photon.app/Contents/MacOS/Photon --launch-file %ROM%</command>
Pegasus  extension: photon
         launch: /Applications/Photon.app/Contents/MacOS/Photon --launch-file {file.path}
```

- **Names:** separators, control characters and characters Windows reserves become `_`. Leading
  dots, trailing dots and spaces go, reserved device names get a suffix, and length is capped in
  bytes on a character boundary. Titles that end up equal, ignoring case, all get part of their app
  id, so a name does not depend on the library's order.
- **Writes:** only directly inside the chosen folder, through a temporary file and a rename, so a
  link planted there is replaced and not followed. A file already there is replaced only if it is a
  Photon launcher file; any other is left alone and counted as skipped. Nothing is deleted.
- The files hold ids, not addresses or credentials. They work on the device that wrote them;
  removing and adding the server again gives it a new id, so export again after that.

## Slices

1. Command line, link, macOS registration, hand-over, holding and refusing.
2. The export action.

Deferred: removing files of games that left the library, artwork, a Pegasus metadata file, Linux
`.desktop` entries, opening a `.photon` file from Finder (a document type), Linux and Windows
registration, iOS and tvOS. Android intents are out of scope: there is no Android client.

Known gap: right after a cold start the list of running sessions may arrive after the library. A
request for a game already running elsewhere is then sent as a new launch, as a quick click would
be, and the server's answer is shown.
