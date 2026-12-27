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
Without it the request goes to the server that is open or being opened. A request never switches
servers by itself: while Photon runs, one naming another saved server is refused with that server's
name. When Photon was started for the request, on the command line or by the link that opened it,
and it names a saved server other than the one used last, Photon opens neither and asks: "Switch
server" opens the one it names, launches, and makes it the one used last (as opening any server
does); Cancel, which has the focus, drops the launch and opens the one used last. A server's id in a
link is an identifier, not consent.

## Security rules

Any web page or program can open a link, so a link may do only what a click on a tile does.

1. It carries ids only: no address, token, credential, launch option or path. Anything else in it
   (another host, extra path segments, other or repeated query keys, a fragment, percent-encoding)
   refuses the whole request.
2. Ids are checked for length and characters before use. Links over 128 bytes and launcher files
   over 256 bytes are refused. A launcher file may be a link to one, as folders of games
   often are; only an open regular file is read, and whatever is wrong with one the message is the
   same: it is not a launch link.
3. It acts only on a server that is already saved and signed in. It never adds a server, accepts a
   certificate, or signs in with anything but the stored sign-in.
4. It launches as a tile's Play does (`AppModel::tile_launch`): the launch guard, then core's
   `Press`. The loader shows at once and Cancel works.
5. It is weaker than a press. It is refused while a launch is out or its loader is up, a session
   is on screen, a session is still closing, or the person's own Play is waiting. A launch is out
   until core has finished that press's own action: core counts the session starts it finishes, in
   the order they were sent. Whatever else is published meanwhile, a problem of another request
   included, is no answer. It never joins or takes over a
   running session, here or on another device: Photon goes to that game's page and says it is
   already running, and Continue playing is the person's to press.
   Refusals show a message and change nothing.
6. `launch` is the only verb. Signing out, settings and ending a session are not reachable.
7. Only validated ids are logged, never the link, the file's path or its contents, and at most
   three lines a second.

## Signed out, or still starting

- **Held:** while the server opens, its sign-in is restored, its library loads and the account's
  running sessions are read for the first time (core's `PlayerState::sessions_list`). Launching
  before that list could start a game that already runs a second time; if it cannot be read, the
  request is refused. A request is held for at most 30 seconds, however late the next refresh.
- **While held** a notice says "Starting <game> when your library loads" with Cancel; before the
  sign-in it names no game. Anything the person does instead drops the request: going to a page
  other than Home or the library, any Play, a sign-in, a sign-out, a change of server.
- **Signed out, or while the person signs in:** refused, with a message on the sign-in, server
  list or add-server screen that names no game. It is not kept for after the sign-in.
- **Another request already held:** the first one wins, as with the launch guard.

The message is a toast on the signed-in pages, a line on the screens before them, and a timed
banner over a playing stream; under the launch loader it waits until the loader goes. A bad command
line, one with an argument that is not text or that Photon does not know included, prints to standard
error and exits with code 2 without opening a window; the message names at most a flag, never a value.
What macOS and Xcode add for AppKit (`-NS…`, `-Apple…`, `-com.apple.…`, `-psn_…`) is left alone.

## Photon already running

Photon is not a single-instance app: running the binary inside `Photon.app` twice without a request
gives two Photons. macOS itself delivers a *link* to the running app. A process started with
`--launch` or `--launch-file` starts only if no other Photon can take the request:

1. It takes the start-up lock (`shells/photon/src/platform/start_lock.rs`): `flock` on `start.lock`
   in Photon's own directory (`~/Library/Application Support/…`, 0700). Every Photon takes it if it
   is free and keeps it until it exits; the system frees it however the process ends.
2. If another process has it, that Photon is running, starting or quitting. This one waits (at most
   20 seconds) until the holder has its window and has written its process id in the file, passes the
   link to it with `/usr/bin/open`, and exits. A Photon that quits clears its id first; once it is
   gone the lock is free and this one starts. If the link cannot be passed it says so and exits with code 1.
3. With the lock, it still looks for a running Photon with its bundle id (one that runs without the
   lock because two were opened), and passes the link to that one.

So of two launch commands run at the same instant one starts Photon and the other's request goes to
it, where the rules above refuse it while the first launch is held or out. Limits:

- Starting Photon twice without a launch request still opens two, as before. That includes a
  Photon that macOS starts for a link at the same moment as a launch command.
- An unbundled build (`cargo run`) has no bundle id, so it neither locks nor hands over.
- If the lock cannot be used (no home directory, a file system without locks), start-up is as it
  was without one.
- Linux and the stub take no launch from outside, so nothing locks there. The lock itself is
  portable.

## Registration

- **macOS, release bundles only:** `CFBundleURLTypes` in `shells/photon/macos/Info.plist`.
  `scripts/build/photon-macos-app.sh` takes it out of a dev bundle, so that one cannot compete with
  the installed Photon for links. GPUI's `on_open_urls` receives the links; it is set before the
  app runs, because a link that starts Photon arrives during start-up.
- **Linux and Windows:** later. Parsing, holding and refusing are portable. The Linux binary reads
  the same arguments and logs that `--launch` is ignored; it still needs a `.desktop` file with
  `x-scheme-handler/photon`, and its own hand-over to a running Photon.

## Export

"Export launcher files" (Account, Storage) asks for a folder and writes one `<title>.photon` per app in the library.
Each holds one line, the link with the saved server's id. One neutral format was chosen because
both frontends list files by extension and pass the path to a command:

```
ES-DE    <extension>.photon</extension>
         <command>/Applications/Photon.app/Contents/MacOS/Photon --launch-file %ROM%</command>
Pegasus  extension: photon
         launch: /Applications/Photon.app/Contents/MacOS/Photon --launch-file {file.path}
```

- **Names:** separators, control characters, and what Windows reserves or a shell acts on (`$`,
  quotes, `;`, `&` and so on) become `_`, as do leading dashes. Characters that are not drawn or
  that reorder text go. So do edge dots and spaces; device names get a leading `_`; length is
  capped. Titles that end up equal, ignoring case, all carry their app id, whatever the order.
- **Writes:** only directly inside the folder the player chose, which is opened when it is chosen
  (the folder itself, not a link to one; links among its parents are fine) and kept open: every file is created in it, never by its
  path again. And only where nothing is: no file is ever
  overwritten or deleted. If another server's or game's launcher file has the name, the new one
  carries its app id and the count is reported. Any other file, a symbolic link included, is left
  alone and that game is reported as left out.
- The files hold ids, not addresses or credentials. They work on the device that wrote them;
  removing and adding the server again gives it a new id, so export again after that.

## Slices

1. Command line, link, macOS registration, hand-over, holding and refusing.
2. The export action.

Deferred: removing files of games that left the library, artwork, a Pegasus metadata file, Linux
`.desktop` entries, opening a `.photon` file from Finder (a document type), Linux and Windows
registration, iOS and tvOS.

Android (ADR-0008) takes the link through an intent filter, at a cold start and while the app runs,
by the same rules (`shells/photon/android/src/links.rs`). It has no command line, and the export of
launcher files is not offered for it yet.
