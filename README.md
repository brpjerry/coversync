# coversync

A music library manager and tag editor that runs as a lightweight daemon with a
browser-based UI. It indexes an **Inbox** of unmanaged music and imports albums
into a managed **Library**, copying or moving files into a folder structure you
define while enforcing tag and album art rules and filling in or correcting tags
during import. The Library syncs to other devices with the
[Linux app](#desktop-app), the [sync agent](#sync-agent), and the
[Android app](#android-app).

This is an early-stage project designed for a single user with a password (see
[Signing in](#signing-in)) on a home server.

## Features

**Browse and play**

- Album grids for the **Inbox** and the **Library**, with covers, search, a sort
  menu, and a player. Changes show in every visible browser tab at once.
- Filters in the sidebar for most tags, for Collection, and for **Needs
  attention**: albums without a required tag or cover, or with gaps in their
  track or disc numbers.
- **Appearance** sets the cover size, what the sort menu and filters offer, and
  the theme. Each browser keeps its own theme, and the desktop app has one for
  all its servers: Default follows the system's light or dark, and OLED is flat,
  on true black.

**Import**

- **Upload** albums by dropping folders or files on the Inbox, or with the
  button in the top bar (see [Uploading albums](#uploading-albums)).
- **Import** brings an album into the Library, named by your folder structure.
  coversync asks for the tags your rules require. Select several albums to
  import them one after another. With Smart suggestions off, importing a single
  album opens the tag editor first.
- **Smart suggestions** look an album up on MusicBrainz, by its sound or its
  tags, and offer missing tags, corrections, and the cover. Turn them on in
  Inbox setup.
- **Autofill** fills empty tags on import, such as track numbers from file names
  or the album artist from the artist.
- **Inbox setup** also chooses between Copy and Move, and whether an album's
  date added is the day you import it or the date of its newest file.

**Keep the Library in order**

- **Library setup** holds the [folder structure](#folder-structure), the tags
  and cover every album must have, how names are [split](#multiple-values) and
  tags [corrected](#substitutions), and which tracks to hide in the Library and
  leave off synced devices, such as instrumentals.
- **Edit tags** changes an album's tags, or a few tags of all selected albums. A
  save also moves the files to where the folder structure puts them now. After
  you change the structure, **Move files to match** does that for every album.
- [Collections and custom tags](#collections-and-custom-tags) are your own, for
  filtering, rules, and folder names.
- **Undo import** and **Undo last save** take changes back, and a trash folder
  keeps deleted albums for a while.

**Sync**

- The [Linux app](#desktop-app), the [sync agent](#sync-agent), and the
  [Android app](#android-app) keep a copy of the Library on other devices. Sync
  setup has settings for each device: its folder structure, the original files
  or FLACs as Opus at 128 to 256 kbit/s, covers, and Auto sync.

### Before you start

- **The Library folder** has to be on a local disk with a case-sensitive file
  system: ext4, btrfs, or NTFS as mounted on Linux, not a network share or FAT.
  The Inbox, Library, and trash folders can't be inside one another.
- **Album folders in the Library** should hold nothing but tracks and cover art.
  A save that would move an album out of a folder with other files is refused.
- **Import never changes the originals**: tag edits go into the Library's copy.
  It takes only the tracks and the cover. Copy leaves the original tracks in
  place and hides them from the Inbox. Move puts them in the trash folder, or
  deletes them if none is set. Everything else, such as the original cover file,
  scans, and logs, stays where it is either way.
- **Delete doesn't ask first.** It takes the album's tracks and every folder
  that holds no other audio, with the covers, scans, and logs in it. Without a
  trash folder in Inbox setup, they're gone for good. Paired devices delete an
  album that was in the Library on their next sync.
- **The trash folder** keeps deleted albums and the originals of Move imports
  for 30 days, or as long as you set. To bring back a deleted album, move its
  files back to where they were, and rescan. The `.coversync-trash` file with
  them says where that is.
- **Undo import** deletes the album from the Library, with any edits, and shows
  the originals in the Inbox again. It works while they're still there: after
  Copy until you choose **Unhide all**, after Move until their days in the trash
  folder are over. It stops working if you move the Library folder or delete the
  album.
- **Undo last save** gives an album's files back the tags, embedded art, and
  names they had before the last save or move, then steps back through earlier
  ones. Saves are kept as many days as the trash, even without a trash folder.
  One can't be undone after another program has changed the files, and an undo
  can't be undone.
- **Formats**: FLAC, MP3, AAC, Ogg Vorbis, and Opus stay as they are. WAV, AIFF,
  ALAC, WavPack, and Monkey's Audio become FLAC on import, which takes `ffmpeg`.
  The audio is checked to be the same, but unusual tags may not carry over.
  Musepack, hybrid WavPack, audio FLAC can't hold exactly (such as
  floating-point), and files with several audio streams can't be imported.

### Folder structure

A template for the path of each file inside the Library folder, such as
`{album_artist}/{year} - {album}/{track_number} - {title}`. Library setup lists
all variables and shows a preview.

- **Variables**: `{track_number}` has at least two digits. The file extension is
  added automatically. A tag with several values gives its first:
  `{album_artist}` for `Ado;Eve` is `Ado`.
- **Length**: `{album:40}` cuts a value to at most 40 characters, at the end of
  a word if one is near.
- **Conditions**: `{% if … %}`, `{% elif … %}`, `{% else %}`, and `{% endif %}`
  can span lines and folders (`/`) and be nested. They test whether a tag has a
  value (`collection`), compare it (`collection == "Soundtracks"`,
  `collection != "Live"`, `collection in ("Anime", "Games")`, `not in`), or ask
  for `multi_disc` or `single`, joined with `and`, `or`, `not`, and `(…)`.
  - Any of a tag's values can match `==` and `in`. An absent tag satisfies `!=`
    and `not in`. A quoted value ends at the next quote of the same kind and
    can't contain `%}`.
  - An album has one disc when its disc total is 1, or when it has neither a
    disc number nor a total. It's a single when its track total is 1, too.
    Totals come from their own tags or a number like `2/3`.
- **Optional parts**: `< >` is left out when a variable in it is empty, when it
  has `{disc_number}` and the album has one disc, or when it has
  `{track_number}` and the album is a single. A folder with nothing but omitted
  parts and spaces is left out, too.
- **Reusable parts**: `{% set name = … %}` or `{% set name %}…{% endset %}` at
  the top, then `{name}`, which wins over a tag of that name. It takes no length
  limit and can't be used in conditions or inside `< >`.
- **Whitespace**: line breaks and the indentation around them don't count;
  spaces within a line do.
- **Safe names**: names work on Windows, SMB shares, and FAT32 or exFAT cards.
  `/ \ : * ? " < > |` are replaced in tag values and not allowed in the
  template's own text. Names Windows reserves (`CON`, `NUL`, `COM1`, …) and file
  names that start with `.`, which scans skip, get a `_` in front. Dots and
  spaces at the end are dropped, and names are cut to 180 bytes, not counting
  the file extension.

The default,
`{album_artist}/{album}/<{disc_number}-><{track_number} - >{title}`, names files
`2-05 - Title`, `05 - Title`, or `Title`. `<Disc {disc_number}>/` makes disc
folders only for albums with several discs. Import requires every tag an album's
branch of the template uses outside `< >`, except `{collection}`.

### Multiple values

The separator, `;` by default, joins the values of a tag. One inside brackets
doesn't split: `Unit (A;B);Eve` is `Unit (A;B)` and `Eve`.

In tags that name people, except sort names, import and MusicBrainz suggestions
also split at phrases: `feat.`, `ft.`, `featuring`, and `(CV` by default.
`Ado feat. Eve` becomes `Ado;Eve`, and `Hoshizora Rin (CV. Iida Riho)` becomes
`Hoshizora Rin;Iida Riho`. Case doesn't matter, and a phrase inside a word
doesn't count. What you type in the import dialog is never split.

### Substitutions

Each rule is a vim-style command, `s/pattern/replacement/flags`, that changes
the tags you choose, on import and in MusicBrainz suggestions. Rules run in
order, after names are split, and not on what you type in the import dialog.

- **Pattern**: Perl-style, such as `(a|b)+`, `\d{4}`, or `\b`, without
  look-around or back-references. Any ASCII punctuation except `\` can replace
  the `/`.
- **Replacement**: `&` or `\0` is the whole match, and `\1` to `\9` are its
  groups. `\u` and `\l` change the case of the next character, `\U` and `\L` of
  everything up to `\E`.
- **Flags**: `g` replaces every match instead of the first, and `i` ignores
  case.

`s/ \(Live\)$//` on the title turns `Song (Live)` into `Song`, and
`s/^(.+), The$/The \1/` on the artist turns `Beatles, The` into `The Beatles`.
Tags with several values are changed one value at a time, and a rule that would
leave a tag empty is skipped.

### Collections and custom tags

Both are set in Library › Custom tags. A collection is a named group of albums.
You choose it on import or in the tag editor, and it's saved in the files'
`COLLECTION` tag. In folder structures, `{collection}` is always optional:
`{collection}/{album_artist}/{album}/…` places uncollected albums directly under
`{album_artist}`.

A custom tag holds text, one value per album or per track. One named
`Anime Series` is `{anime_series}` in folder structures and `ANIME_SERIES` in
the files. Renaming it changes neither.

## Install on Arch Linux

Each [release](https://github.com/brpjerry/coversync/releases) has three pacman
packages: `coversync` (the server), `coversync-desktop` (the
[desktop app](#desktop-app)), and `coversync-agent` (the
[sync agent](#sync-agent)). Install the server and start it as a user service:

```sh
sudo pacman -U coversync-0.3.0-1-x86_64.pkg.tar.zst
sudo pacman -S --asdeps ffmpeg       # optional: converts WAV, AIFF, … to FLAC on import, and FLAC to Opus for devices
sudo pacman -S --asdeps chromaprint  # optional: finds albums on MusicBrainz by their sound
coversyncd set-password              # the password to sign in with
systemctl --user enable --now coversyncd
loginctl enable-linger               # keeps it running while you're logged out
```

Open <http://127.0.0.1:8770/> and sign in. Choose your Inbox folder in Inbox
setup and your Library folder in Library setup, both under Setup in the sidebar.
To open it from other devices, put it
[behind a reverse proxy](#behind-a-reverse-proxy).

Matching albums by their sound also takes a
[free AcoustID key](https://acoustid.org/new-application), which goes into Inbox
setup.

To build the packages from the current commit, run this in the repository:

```sh
commit=$(git rev-parse HEAD)
mkdir -p dist
git show "$commit:packaging/arch/PKGBUILD" > dist/PKGBUILD
git archive --prefix=source/ --add-virtual-file="source/.source-revision:$commit" \
  -o dist/source.tar "$commit"
(cd dist && makepkg --cleanbuild --syncdeps)
```

## Build and run

You need stable Rust and Node with pnpm, and Linux to run it on.

```sh
(cd web && pnpm install && pnpm build)   # the UI, which coversyncd has built in
cargo build --release -p coversyncd
target/release/coversyncd set-password
target/release/coversyncd --inbox ~/Music
```

Then open <http://127.0.0.1:8770/>.

## Running the server

### Options

- `--inbox`: sets the Inbox folder if none is saved yet. After that, change it
  in Inbox setup.
- `--listen`: the address and port, `127.0.0.1:8770` by default.
- `--state-dir`: the folder for `inbox.sqlite3`, by default
  `~/.local/state/coversync`. It holds the Inbox index, the password, paired
  devices with their sync settings, and the other settings. Only Library setup's
  rules are in the Library folder.
- `--cache-dir`: the folder for covers, lookups, and the Opus files made for
  devices (about 85 MB per hour of music at 192 kbit/s), by default
  `~/.cache/coversync`. What's missing in it is made again.

### Service

The package's unit is `/usr/lib/systemd/user/coversyncd.service`. Change it with
`systemctl --user edit coversyncd`, then run
`systemctl --user restart coversyncd`. To use other options, for example:

```ini
[Service]
ExecStart=
ExecStart=/usr/bin/coversyncd --listen 127.0.0.1:9000
```

`ReadOnlyPaths=/path/to/inbox` keeps coversync from ever changing a folder, such
as an Inbox that another program syncs. Imports from it can then only copy, and
uploads need an uploads folder outside it. The log is in
`journalctl --user -u coversyncd`.

For your own build, copy the unit and point it to the binary:

```sh
install -Dm755 target/release/coversyncd -t ~/.local/bin/
install -Dm644 packaging/arch/coversyncd.service -t ~/.config/systemd/user/
sed -i 's|/usr/bin/|%h/.local/bin/|' ~/.config/systemd/user/coversyncd.service
systemctl --user daemon-reload
systemctl --user enable --now coversyncd
```

### Signing in

There is one user. The password is set on the server, never in the browser:

```sh
coversyncd set-password                              # asks twice
printf '%s\n' "$PASSWORD" | coversyncd set-password  # or reads one line
```

It needs at least 8 characters. If the service has its own `--state-dir`, pass
the same one. You can do this while the service runs. Setting it again changes
the password and signs out every browser, while paired devices stay paired.
Until there is a password, only the login page opens.

Browsers stay signed in until you choose **Sign out** or don't use coversync for
90 days. After five wrong passwords, a client gets one try a minute.

Don't put services you don't trust on the same host name, on another path or
port: they could use your session. Give them a host name of their own.

### Pairing devices

Each app or device gets a token of its own, with one of two permissions:

- **Manage and sync** can do everything but manage devices and how they pair.
  The desktop app needs it, and a phone that should stream or manage the
  Library.
- **Sync only** can sync files and report how it went, for a music player.

1. Open coversync in a browser at the address the device will use, and click
   **Add device** in Sync setup. Enter a name and choose the permission. The
   dialog shows a QR code, a code such as `K7QM-4ZTD`, and the server's address.
   The code works once, for 10 minutes, while the dialog is open.
2. Scan the QR code with the phone, or enter the address and the code in the
   app.
3. The dialog shows which device paired. If it wasn't yours, click **Remove**.

**Replace an existing device**, after a reinstall for example, gives the new one
the old one's entry and sync settings and locks the old one out. **Edit**
changes a device's name or permission. **Remove** ends its access at once and
deletes its sync settings; the files on it stay. All this takes a browser signed
in with the password, so a lost phone can't add devices or lock out others.

Devices pair over HTTPS only, or on the server itself. If your network is
already encrypted, such as with Tailscale or WireGuard, turn on **Allow pairing
over plain HTTP** in Sync setup.

### Behind a reverse proxy

`coversyncd` speaks plain HTTP only. To use it from other machines, put a
reverse proxy with HTTPS in front, or your password and session cross the
network unencrypted. With [Caddy](https://caddyserver.com) on the same machine,
this is all it takes:

```caddyfile
music.example.com {
	reverse_proxy 127.0.0.1:8770
}
```

If only your own network knows the name, add `tls internal` to the block, and
install Caddy's root certificate (`pki/authorities/local/root.crt` in its data
folder) on every device that should connect.

Another proxy has to

- run on the same machine as `coversyncd` and connect to it at `127.0.0.1`, as
  it ignores forwarded headers from elsewhere,
- set `X-Forwarded-Proto` to `https`, or devices can't pair, and
  `X-Forwarded-For` to the client's address, or all clients share one limit on
  wrong passwords,
- pass on responses as they come, without buffering (nginx:
  `proxy_buffering off`), for live updates, syncing, and the MCP server,
- take request bodies of 64 MB (nginx: `client_max_body_size 64m`), and wait
  some minutes for an answer, as large imports take a while (nginx:
  `proxy_read_timeout 10m`),
- offer HTTP/2 to browsers. With HTTP/1.1 they open only six connections to a
  server, and each visible coversync tab keeps one, so several tabs can block
  each other.

Never put something that only forwards TCP in front of it on the same machine,
such as `socat`, `ssh -R`, or some containers' port forwarding: every client
then looks like the server itself, and devices could pair over plain HTTP.

To serve coversync under a path, build the UI for it with
`(cd web && BASE_PATH=/coversync pnpm build)`, then build `coversyncd` again.
Write the path as in the address, with other than ASCII characters
percent-encoded (`/m%C3%BCsik`). The proxy has to remove it from requests:

```caddyfile
example.com {
	redir /coversync /coversync/
	handle_path /coversync/* {
		reverse_proxy 127.0.0.1:8770
	}
}
```

The packages' UI only works at the root of a host name.

### Uploading albums

Drop album folders or files on the Inbox, or click the upload button in the top
bar. Each folder becomes an album folder with its subfolders; loose files go
together into one named `Upload`. Hidden files and file types that don't belong
to an album are skipped. Nothing is overwritten: if a name is taken, the new
folder gets a number, as in `Album (2)`. An upload goes on by itself after a
dropped connection, and starts over after a restart of `coversyncd`. Leaving the
page stops it.

Uploads go to `Uploads` in the Inbox folder, unless you set another uploads
folder in Inbox setup, for example because `coversyncd` can't write to the
Inbox. If you change it, albums in the old one stay on disk, but leave the Inbox
if that folder is outside the Inbox folder.

`tools/upload.py` uploads a folder from a terminal.

### Moving the Library

The Library folder has everything about the Library in it: the music, and in
`.coversync` the index, Library setup, and what **Undo last save** needs. To
move it to another disk or server:

1. Stop `coversyncd`: `systemctl --user stop coversyncd`.
2. Copy the folder with its modification times, so files don't have to be read
   again: `rsync -a /old/Library/ /new/Library/`.
3. On a new server, also copy the state directory before `coversyncd` first runs
   there, to keep the password, paired devices, and other settings. If the
   server's address changes, devices have to pair again, with **Replace an
   existing device**.
4. Start `coversyncd` and choose the new folder in Library setup. It takes over
   the rules saved in the folder.

If the folder's path changes, earlier imports can't be undone any more.

- **One server per folder**: never let two of them use the same Library folder
  at the same time.
- **Backups**: stop `coversyncd` first, then copy the Library folder with
  `.coversync` and the state directory.
- **A disk that isn't mounted**: without its database the Library is closed.
  Library setup says why, nothing is changed, and devices keep their files.
  Mount the disk and rescan. To start a new Library there instead, clear the
  folder in Library setup, save, and choose it again.
- **Parts of the Library on another disk**: `rsync -a` copies links as links, so
  copy what they lead to separately. If such a disk isn't mounted and leaves an
  empty folder, a scan takes its albums out of the Library, and devices delete
  their copies.
- **Files that can't be read**, because of permissions or a disk error, stay in
  the Library and on devices until they can be. The log names them.
- **Damaged tags**: when a field in an MP3's tag can't be read, the album shows
  without it and the log names it. Editing other tags leaves it in the file, or
  is refused if that isn't possible.

### MCP server

AI assistants can browse, tag, import, and organize your music through the MCP
server at `/api/mcp` (Streamable HTTP). They get the list of tools and how to
use them from the server.

1. In Sync setup, click **Add device** and choose **Manage and sync**.
2. While the dialog is open, trade the code for a token:

   ```sh
   curl https://music.example.com/api/pair \
     -H 'Content-Type: application/json' -d '{"code": "K7QM-4ZTD"}'
   ```

3. Give your client the address and the `token` from the answer:

```json
{
  "mcpServers": {
    "coversync": {
      "url": "https://music.example.com/api/mcp",
      "headers": { "Authorization": "Bearer cst_…" }
    }
  }
}
```

The token can delete albums and change settings. **Remove** the device in Sync
setup to end its access.

## Desktop app

The desktop app for Linux shows the server's UI in a window of its own, signed
in as a device instead of with your password. It can also keep a copy of the
Library on the computer. On Arch Linux, install `coversync-desktop` from a
[release](https://github.com/brpjerry/coversync/releases):

```sh
sudo pacman -U coversync-desktop-0.3.0-1-x86_64.pkg.tar.zst
```

To build it yourself, you need Qt WebEngine 6.11 or later (Chromium 140), a C++
compiler, and Rust:

```sh
sudo pacman -S --needed base-devel qt6-base qt6-declarative qt6-webengine
cd apps/desktop-linux
cargo run                  # asks for the server's address
cargo build --release      # builds target/release/coversync-desktop
```

For pairing links and the icon of notifications, a local build also needs its
desktop entry. With `coversync-desktop` on your `PATH`, run this in the
repository:

```sh
install -Dm644 apps/desktop-linux/io.github.brpjerry.coversync.desktop \
  ~/.local/share/applications/io.github.brpjerry.coversync.desktop
install -Dm644 apps/desktop-linux/ui/logo.svg \
  ~/.local/share/icons/hicolor/scalable/apps/io.github.brpjerry.coversync.svg
xdg-mime default io.github.brpjerry.coversync.desktop x-scheme-handler/coversync
```

- **Pairing by code**: enter the server's address, then a code from **Add
  device** with **Manage and sync** (see [Pairing devices](#pairing-devices)).
  You can also sign in with the password, but then the computer can't sync.
- **Pairing by link**: open **Add device** in a browser on the same computer,
  click **Copy link**, and open the link. The app asks before it pairs.
- **The keychain** holds the device's token, so pairing needs one: GNOME
  Keyring, KeePassXC, or KWallet. If you lose it, pair again with **Replace an
  existing device**.
- **A private CA**, such as Caddy's own or mkcert's, has to be in the system's
  certificate store. On Arch Linux: `sudo trust anchor root.crt`.
- **A server behind another login**, such as a proxy's password prompt, doesn't
  work in the app.
- **Another server**: `--server URL` or the variable `COVERSYNC_SERVER` opens
  one for this run only, also in an app that is already running. If the server
  can't be reached, the app lets you try again, enter another address, or
  **Forget this server**, which deletes its token and sign-in from the computer.
- **This app**, under Setup in the sidebar or with `Ctrl+,`, has this computer's
  settings: the **Folder** for its copy of the Library, and **Sync this
  device**, which turns the [sync agent](#sync-agent) on. That takes the
  `coversync-agent` package. While it's on, the app plays tracks from the folder
  when it can.
- **Scrolling**: `COVERSYNC_MOMENTUM=0` turns off the momentum that the app adds
  to two-finger scrolling.
- **More than 60 Hz**: Qt WebEngine draws 60 frames a second on any display.
  `apps/desktop-linux/patches/qt6-webengine-use-the-screens-refresh-rate.patch`
  changes that. It was written for Qt WebEngine 6.11.3. Apply it in `prepare()`
  of Arch's `qt6-webengine` PKGBUILD.
- **Logs** go to the terminal. `RUST_LOG=coversync_proxy=debug` adds the
  requests to the server, and `QT_LOGGING_RULES="js=true"` all console messages
  of the pages.

## Sync agent

`coversync run` keeps a folder on a Linux computer in step with the Library,
with no app open. The `coversync-agent` package has it, with a systemd user
unit:

```sh
sudo pacman -U coversync-agent-0.3.0-1-x86_64.pkg.tar.zst
```

First pair the computer in the [desktop app](#desktop-app): the agent uses that
pairing, from the keychain. Then turn it on under **This app** there, or in a
terminal:

```sh
mkdir -p ~/Music/Library      # the folder has to exist
coversync setup --server https://music.example.com/coversync --root ~/Music/Library
systemctl --user enable --now coversync-agent
systemctl --user status coversync-agent    # what it's doing
```

The server's address has to be the one the app is paired with, with its path if
it has one. `coversync setup` alone shows the server and the folder. They are in
`~/.config/io.github.brpjerry.coversync/sync.json`. After a change, restart the
agent. To try others, stop it and run `coversync --config other.json run`.
Everything else is in the device's **Sync settings** in Sync setup on the
server.

- **When it syncs**: after a change in the Library, once **Wait after changes**
  has passed, on startup and after sleep, and at once on **Sync now**. It
  retries by itself when the server or the network is away.
- **Only on Wi-Fi** (any unmetered network) and **Only while charging** in Sync
  settings: auto sync waits until that's the case, and stops when it no longer
  is. The first takes NetworkManager, the second UPower; without them, the
  conditions always count as met. **Sync now** ignores them.
- **The folder** should be empty at first: a sync replaces files where its own
  go, and moves or deletes copies of tracks and covers. Other files stay. If the
  folder is missing later, the agent waits, in case its disk isn't mounted. If
  it was emptied, hidden files included, auto sync waits until you choose **Sync
  now**. Files you deleted or changed in it come back with **Check files**. Both
  are in Sync setup, in a browser signed in with the password.
- **Exit codes**: 2 means that the settings lack something, and 3 that the
  computer isn't paired or was removed on the server. systemd doesn't restart it
  then. Fix the settings or pair again, then start the unit.

## Android app

`apps/android` keeps a copy of the Library in a folder on an Android phone,
where any music app can play it. The app shows and plays the Library, with or
without the server, and **Manage library** opens the server's UI. It needs
Android 11 or later. Releases don't include it, so
[build it](#building-the-android-app).

- **Pairing**: choose **Add device** in Sync setup, with **Manage and sync**.
  Scan the QR code with the phone's camera or with **Scan code** in the app, or
  type in the address and the code. With **Sync only**, the phone can't stream
  or open **Manage library**.
- **A private CA** has to be installed on the phone first: Settings > Security >
  Install a certificate > CA certificate. The names vary between phones.
- **Files**: syncing takes **All files access**, which the app asks for. The
  folder is `Music/Coversync`, or one you choose in **Settings**, also on an SD
  card. It should be empty at first: a sync replaces files where its own go, and
  moves or deletes copies of tracks and covers. Other files stay. If the card is
  taken out, syncing goes on once it's back. If the folder was emptied, hidden
  files included, auto sync waits until you choose **Sync now**. Files you
  deleted or changed in it come back with **Check files** in Sync setup, in a
  browser signed in with the password.
- **Albums**: a cloud on a cover means that the album isn't on the phone, a ring
  that part of it is. The rest is streamed. Search, sorting, and filters work
  offline.
- **Syncing** that starts with the app open continues with the screen off or
  another app open. If you allow notifications, one shows how far it is and can
  stop it. A stopped sync goes on with the next change or **Sync now**. Android
  allows 6 hours a day in the background; opening the app starts that anew.
- **Auto sync** follows the phone's **Sync settings** on the server. With the
  app closed, it checks every 15 minutes for up to 10 minutes. Android delays
  the checks of apps you rarely open: **Allow in the background** in Settings
  prevents that.
- **Manage library** can upload files, but not folders.

### Building the Android app

On 64-bit x86 Linux, with a JDK, the Android SDK in `ANDROID_HOME` with its NDK
(r28 or later), and Rust from rustup:

```sh
rustup target add aarch64-linux-android x86_64-linux-android
cd apps/android
./gradlew :app:installDebug     # on a connected phone; :app:assembleDebug only builds it
./gradlew :app:assembleRelease  # an APK in app/build/outputs/apk/release
```

The debug app is separate from a release, with its own name and folder
(`Music/Coversync debug`). Android only installs a release build that is signed.
For that, put the key into `apps/android/keystore.properties`:

```properties
storeFile=/path/to/release.jks
storePassword=…
keyAlias=…
keyPassword=…
```

The variables `RELEASE_STORE_FILE`, `RELEASE_STORE_PASSWORD`,
`RELEASE_KEY_ALIAS`, and `RELEASE_KEY_PASSWORD` do the same.

## Develop

[AGENTS.md](AGENTS.md) lists the folders of this repository and the checks CI
runs.

```sh
(cd web && pnpm dev)        # Vite on :5173, proxying /api to 127.0.0.1:8770
cargo test --workspace && cargo clippy --workspace --all-targets
(cd web && pnpm check && pnpm test)
COVERSYNC_PASSWORD=… tools/ui_smoke.py http://127.0.0.1:8770/ shots/   # read-only tour of the UI
```

The tour needs Firefox, geckodriver, and python-websocket-client, and an album
in the Inbox and one in the Library. `--help` lists its other modes, some of
which change settings, pair devices, or import albums. Run those only against a
server of their own, with its own `--state-dir`, `--cache-dir`, and Library
folder.

`lofty` needs the crate `paste`, which is no longer maintained
(RUSTSEC-2024-0436), so `[patch.crates-io]` in the root `Cargo.toml` puts
`crates/paste` in its place: one line that passes the macro on to `pastey`, its
maintained successor. Once a `lofty` release no longer lists `paste` among its
dependencies, update `lofty` and remove `crates/paste` and the patch. Cargo
warns that the patch "was not used in the crate graph" if it stays behind.

### Release

1. Set `[workspace.package].version` in the root `Cargo.toml`, `version` in
   `apps/desktop-linux/Cargo.toml` (outside the workspace; the Linux app reports
   it when it pairs) and `pkgver` in `packaging/arch/PKGBUILD` to the new
   version, with `pkgrel=1`. Update the version in this README's install
   commands and in step 2, and describe the changes in
   `release-notes/vX.Y.Z.md`, which becomes the release's text. Run
   `cargo metadata --format-version 1 > /dev/null` from the repository root and
   from `apps/desktop-linux/` to refresh both lockfiles. Commit the changes and
   merge them to `main`.
2. Tag that commit on `main` and push the tag:
   `git tag v0.3.0 && git push origin v0.3.0` (or trigger `.github/workflows/release.yml`
   via `workflow_dispatch` with a `tag` input). For an Arch packaging rebuild
   without a new upstream version, push a `vX.Y.Z-N` tag (for example
   `v0.3.0-2`), which overrides `pkgrel` and does not mark the release as latest.

The Release workflow (`brpjerry/workflows`) checks that the tag matches the
version, skips redundant test/client jobs and `makepkg` `check()` on minor,
patch, and Arch rebuild releases once prior commit/PR CI is green (unless
`run-ci` is enabled on manual dispatch), builds the Arch packages, and
publishes a GitHub release with the packages and their SHA-256 checksums.

## License

Copyright (C) 2026 Jerry Shen

coversync is free software under the GNU Affero General Public License, version 3
or (at your option) any later version. It comes without any warranty. See
[LICENSE](LICENSE).
