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
sudo pacman -U coversync-0.2.3-1-x86_64.pkg.tar.zst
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

The desktop app (`apps/desktop-linux`) displays a coversync server's UI in a
dedicated Linux window using Qt 6 and Qt WebEngine (Chromium); there are no
Windows or macOS builds. Its settings, server management, and proxies live in
`crates/coversync-desktop-core`, separate from the GUI window, and its offline
fallback page lives in `apps/desktop-linux/ui`. Because the UI is served by the
server, updating the server doesn't require updating the desktop app. All
network traffic from the window goes through a local proxy inside the app on
`127.0.0.1` (`crates/coversync-proxy`):

- Request and response bodies stream in both directions, so cover art, playback
  and seeking, uploads, and server-sent events work just as in a browser.
- The server's path prefix is preserved: `https://n5pro.internal/coversync/` is
  served at `http://127.0.0.1:<port>/coversync/`.
- The app remembers each server's port until you forget it and reuses it when
  available. Cached pages, covers, and UI settings (sort order, sidebar state)
  belong to the local port, so a random port can occasionally bring back those
  of a server that used it before. Pages from one running proxy cannot send
  requests through another.
- The proxy keeps each server's session cookie separately and sends it to that
  server only. It is saved in `cookies.json` in the app's config directory with
  user-only permissions, so signing in with the password lasts across restarts.
  No other cookies are kept, so a login page of another program in front of the
  server doesn't work in the app.
- Only the app's own window can access the proxy. The window authenticates to
  the proxy using a per-launch secret exchanged for a cookie, and requests
  without that cookie are rejected.
- HTTPS servers are validated against the system certificate store, so a LAN
  server using a private CA (such as mkcert) works once that CA is installed in
  the system store.

When no server is configured, the server is unreachable, or the web renderer
process crashes, the window displays a bundled fallback page allowing you to
retry or switch servers. A new server URL entered there is validated before
being saved: its unauthenticated `/api/hello` endpoint must identify it as
coversync. Outdated servers without `/api/hello`, HTTP errors, redirects, and
servers behind external authentication (such as HTTP Basic Auth on a reverse
proxy returning 401) fail this check. Passing `--server` or `COVERSYNC_SERVER`
bypasses the check, whether starting a new instance or targeting a running one.
The saved server address and port assignments are stored in `config.json` in the
app's config directory
(`~/.config/io.github.brpjerry.coversync/`). `--server URL` or
`COVERSYNC_SERVER=URL` selects a server for a single run without saving it. Only
one instance runs at a time: launching the app again focuses the existing window
and switches to the server given by `--server` or `COVERSYNC_SERVER` if set (a
server that is already open isn't reloaded). Links that open a new window, such
as MusicBrainz links, open in your default browser. A lock in the config
directory tells a launch that the app is running, and a socket beside it hands
the launch over. If the config directory can't be written, the app says so and
doesn't start.

On Arch Linux, install the `coversync-desktop` package from a
[release](https://github.com/brpjerry/coversync/releases):

```sh
sudo pacman -U coversync-desktop-0.2.3-1-x86_64.pkg.tar.zst
```

To build and run it yourself, you need Qt 6 with Qt WebEngine, a C++ compiler,
and Rust. It targets Qt 6.9's API, and CI builds and tests it with the current
Qt of Arch Linux (Qt 6.12 with Qt WebEngine 6.140 in December 2026):

```sh
sudo pacman -S --needed base-devel qt6-base qt6-declarative qt6-webengine
cd apps/desktop-linux
cargo run                    # or cargo run -- --server https://n5pro.internal/coversync/
cargo build --release        # builds target/release/coversync-desktop
```

The window is implemented in C++ and QML (`cpp/`, `src/*.qml`) and the rest
in Rust; `build.rs` locates Qt via `qmake` and builds both. It runs natively on
Wayland. Single-instance launches forward their arguments to the running process
over a socket and exit. The fallback page and the settings page
are served from `coversync://app/`, which server pages can't reach, and send
their commands there, with origin verification on every command. Qt logs web
pages' warnings and errors; run with `QT_LOGGING_RULES="js=true"` to see all
their console messages.

Desktop integration—light/dark theme preference and the file chooser behind
"Choose image"—uses `xdg-desktop-portal`, matching GTK apps and browsers. The
app forces Qt's `xdgdesktopportal` platform theme regardless of
`QT_QPA_PLATFORMTHEME` so widget-oriented themes (such as `qt6ct`) don't inject
their own palette into web pages instead of respecting the desktop preference.

The app can be paired with a server to give this computer a dedicated device
entry and token instead of signing in with a password in the window. The device
can later be removed in the server's Sync setup without changing the password.

- **By code:** after the server address is verified, the fallback page prompts
  for a code from the server's **Add device** dialog (or lets you sign in with
  the password instead, like in a browser).
- **By link:** **Add device** also provides a
  `coversync://pair?server=…&code=…` link. Opening it launches or focuses the
  app, displays the server name, and asks for confirmation before pairing.
  Because links can originate anywhere, nothing is sent before you confirm.
  Pages inside the app window cannot trigger `coversync://` or other external
  app links.
- **The token** is stored in the desktop keychain (Secret Service: GNOME
  Keyring, KeePassXC, KWallet) keyed by server URL and attached to every request
  to that server. It is never written to `config.json`, `cookies.json`, or logs.
  If no keychain is available, the app won't pair and displays an error before
  consuming the code.
- **Pairing again** after a reinstall or with a new keychain: generate the code
  using **Replace an existing device** so the computer keeps its existing entry.
- **If removed on the server**, the app returns to its fallback page explaining
  what happened, with options to pair again or sign in with the password.
- **Forget this server** on the fallback page deletes the server's keychain
  token, cookies, and port assignment.

The package installs a desktop entry, which has the desktop route pairing links
to the app, and the icon notifications use. For a local build, install both
yourself, with `coversync-desktop` on your `PATH`:

```sh
install -Dm644 apps/desktop-linux/io.github.brpjerry.coversync.desktop \
  ~/.local/share/applications/io.github.brpjerry.coversync.desktop
install -Dm644 apps/desktop-linux/ui/logo.svg \
  ~/.local/share/icons/hicolor/scalable/apps/io.github.brpjerry.coversync.svg
xdg-mime default io.github.brpjerry.coversync.desktop x-scheme-handler/coversync
```

Because the UI is served by the server, it queries the desktop app for supported
features. The proxy adds a `Coversync-App` header to `/api/hello`; when present,
the UI calls `POST /__coversync-app/v1/capabilities` once on its own origin to
retrieve the capability list, showing app-dependent UI only when advertised so
older apps remain compatible with newer UIs and vice versa. The proxy handles
this path directly and never forwards it (`crates/coversync-proxy/src/app.rs`;
commands are in `apps/desktop-linux/src/app.rs`). Only a page from the server's
own UI can call it: requests require the proxy cookie,
`Sec-Fetch-Site: same-origin`, the proxy's `Origin`, and a JSON body, blocking
external pages, cross-origin or sandboxed frames, and pages from another server
in the same window. All exposed commands are safe for page scripts: none accept
file paths, expose credentials, or change the active server. In a normal
browser, `Coversync-App` is absent and the UI never makes this request.

While the window is in the background, the app shows desktop notifications for
completed scans, imports, and suggestion lookups. The UI sends them via the
standard Web `Notification` API only when the app advertises `notify`; the app
grants permission automatically and forwards them to the desktop notification
service (`org.freedesktop.Notifications`). Clicking a notification raises the
window where the desktop allows it.

The app includes a local settings view for settings stored on this computer
rather than on the server: **This app**, under Setup in the sidebar or via
`Ctrl+,`. It opens in an overlay view above the server page so the page
underneath remains intact and playback continues. The server UI opens it with
the `open-settings` command, offered only when `settings` is advertised.
Currently it configures sync:

- **Sync this device** toggles the [sync agent](#sync-agent) on and off
  (enabling and starting, or disabling and stopping, its systemd user unit) for
  the currently displayed server. It requires the `coversync-agent` package, a
  paired device, and a selected folder. The agent's status line appears beneath
  the switch.
- **Folder** sets where the local copy of the Library is stored, chosen with the
  desktop folder chooser. It is saved to the agent's local config on this
  computer and never sent to the server.
- What the computer syncs and its auto sync settings are configured under
  the device's settings in the server's Sync setup.

While sync is enabled, tracks that exist locally are played directly from the
local copy: the app's proxy serves audio requests from the sync folder without
requesting them from the server. The list of synced tracks is refreshed every 5
minutes from the server's inventory for this device; a local file is served only
if it exists inside the sync folder with the exact byte size recorded by the
server, falling back to streaming otherwise
(`crates/coversync-desktop-core/src/local.rs`). Local files are matched by path
and size (as the sync engine does) without re-hashing on playback, so a file
modified locally without changing its size plays as modified until **Check
files** in Sync setup catches it. A track changed on the server plays as it was
until the next sync. Fetching the device inventory requires pairing the app with
the server rather than signing in with a password. Disabling sync or changing
its folder on the settings page stops local playback from the old folder at
once. Done in a terminal, it takes effect when the list is next refreshed, which
the first track played after those 5 minutes starts.

Qt WebEngine does not provide momentum for two-finger scrolling on Linux, so the
app implements scroll momentum directly. Set `COVERSYNC_MOMENTUM=0` to disable
it.

Qt WebEngine does not report the display's refresh rate to Chromium
(QTBUG-123640), so stock Qt packages cap rendering at 60 FPS regardless of the
monitor. `patches/qt6-webengine-use-the-screens-refresh-rate.patch` forwards the
real refresh rate; it was written for Qt WebEngine 6.11.3 (apply it in
`prepare()` of Arch's `qt6-webengine` PKGBUILD). On a 120 Hz laptop, two-finger
drags across the album grid ran at 55 FPS on Arch's stock package and 111 FPS
with the patch. Without the patch,
`QTWEBENGINE_CHROMIUM_FLAGS=--disable-frame-rate-limit` removes Chromium's cap
so scrolling matches the display, but it is for testing only: view transitions
(such as opening an album) then fail to complete and stop page repaints.

The desktop app uses its own Cargo workspace and lockfile, separate from the
root repository, so building and testing the rest of the project doesn't require
Qt. Set `RUST_LOG=coversync_proxy=debug` to log every request forwarded by the
proxy (warnings are always logged). The fallback page has no build step.

## Sync agent

`coversync run` keeps a folder on a desktop or laptop synced with a server's
Library in the background with no app open. It runs the shared client sync
engine (`crates/coversync-replica`); the CLI lives in `crates/coversync-cli`,
and the `coversync-agent` package bundles it with a systemd user unit:

```sh
sudo pacman -U coversync-agent-0.2.3-1-x86_64.pkg.tar.zst
```

Pair the computer in the [desktop app](#desktop-app), then pick a folder on its
settings page and enable **Sync this device**. The same in a terminal:

```sh
coversync setup --server https://n5pro.internal/coversync --root ~/Music/Library
systemctl --user enable --now coversync-agent
systemctl --user status coversync-agent    # what it's doing, in a line
```

- **Pairing** is done in the [desktop app](#desktop-app), with a code from **Add
  device**, and kept in the computer's keychain. The agent uses the app's
  pairing, so the computer appears as a single device in Sync setup. A computer
  without the desktop app or without a keychain can't be paired. Tokens are kept
  by server address, so one server's is never sent to another. If you used
  `coversync pair` with version 0.2.3 or older, a token in the keychain goes on
  working. With a token file, the agent stops and asks you to pair in the app: to
  keep the device's sync settings, choose **Replace an existing device** and
  **Manage and sync** in Add device.
- **Local configuration** stores the server URL and sync folder path in
  `~/.config/io.github.brpjerry.coversync/sync.json`, which `coversync setup`
  reads and updates. The folder path is never sent to the server. All other sync
  options live in the device's settings in the server's Sync setup. To try other
  settings, stop the agent and run `coversync --config other.json run`.
- **When it syncs.** The agent holds the server's event stream open and syncs
  once the Library has been idle for the device's **Wait after changes** time,
  immediately on **Sync now**, on startup, and on system wake. It also polls the
  server hourly in case the event stream dropped silently. After the network
  returns or changes, it reconnects within about two minutes. Then, and when the
  device's auto sync settings change, it syncs at once if something is waiting.
- **Sync conditions** configured in Sync setup apply to auto sync:
  unmetered networks only (detected via NetworkManager) and charging only
  (detected via UPower, i.e., not on battery). An active auto sync stops
  when the network becomes metered or the charger is unplugged, and resumes once
  the conditions are met again. A condition switched on in Sync setup during a
  sync applies from the next one. **Sync now** always runs immediately
  regardless of conditions. Without NetworkManager, the network counts as
  unmetered, and without UPower, the computer as on AC power. The same goes for
  a service that takes over 10 seconds to respond when the agent starts.
- **Server and network outages** are retried automatically. Failed syncs retry
  after 30 seconds with doubling intervals up to 10 minutes (or 5 minutes up to
  1 hour for local folder errors).
- **The sync folder must already exist.** If the folder doesn't exist (for
  example, on an unmounted drive), the agent waits for it to appear rather than
  creating it. If a previously synced
  folder is missing coversync's marker (`.coversync-replica/`), the agent treats
  it as an empty mount point rather than downloading a duplicate copy; only
  **Sync now** will populate it.
- **A rejected token** (when the device is removed) causes the agent
  to exit with status 3, preventing systemd from restarting it; re-pair and then
  start the unit again. Exit status 2 means the settings lack something or
  still name a token file.

## Android app

`apps/android` keeps a copy of a server's Library in a folder on an Android
phone (Android 11 or later), where any music app can play it, and shows and
plays the Library with or without the server. **Manage library** opens the
server's web UI.

- **Pairing.** In Sync setup on the server, choose **Add device** with **Manage
  and sync**, then scan the QR code with the phone's camera or the app's
  scanner, or type in the address and code. The token is stored encrypted with
  a key from the Android Keystore. If the server's certificate comes from a
  private CA (such as mkcert), install that CA on the phone first: Settings >
  Security > Install a certificate > CA certificate (the wording varies).
- **Library.** The app opens on the albums, with the web UI's search and the
  sorts and filters picked in Appearance. Pinch the albums for 2 to 4 columns,
  or more on a wider screen. The app shows its own copy of the catalog and small
  covers, about 70 kB an album, so all of this works offline; a line under the
  filters then says when the copy was last updated. With the server in reach,
  changes to the music show within seconds, and changes in Appearance when you
  return to the app. On a metered network, the app only downloads the covers you
  look at. A cloud on a cover means the album isn't on this phone, a ring that
  part of it is.
- **Menu.** The button beside the search field, or a swipe to the right over the
  albums, opens the menu: the server and whether it's in reach, **Manage
  library**, **Sync**, and **Settings** with the folder, auto sync, and the
  server.
- **Playback.** An album's page plays the album, or puts it or a track in the
  queue. Synced tracks play from their files, so they work offline. The rest is
  streamed, which takes a phone paired with **Manage and sync**. The queue is
  kept when the app or the phone is closed: Play on a headset or in Android's
  media controls goes on from there. Tracks that can't be played are skipped.
  Android Auto and casting aren't supported.
- **Files.** To sync, the app needs **All files access**, which it asks for,
  because the sync engine writes to the folder directly rather than through
  Android's slower file APIs. The folder is `Music/Coversync` unless you choose
  another, which can be on an SD card. Syncing replaces a file that has the path
  and name of one in the Library. Other files in the folder are left alone and
  listed in Sync setup.
- **Syncing** that starts with the app open continues with the screen off or
  another app open. A notification has its progress and a Stop button; Android
  asks whether to allow it the first time you choose **Sync now**. A sync
  you stop stays stopped until something changes in the Library or in what the
  phone syncs of it, or until you choose **Sync now**. Android allows syncing in
  the background for 6 hours a day; opening the app resets the limit, and the
  next sync picks up where the last one stopped. The button at the top right
  opens the **Sync** page: how far a running sync is, its speed (the average of
  the last 20 seconds) and the files it's copying, or else what's waiting and
  why. It also shows what the last sync copied, what it couldn't, and how much
  room is left.
- **Auto sync** follows the phone's settings in Sync setup: on or off, **Wait
  after changes**, and whether it needs an unmetered network or charging. With
  the app open, a change arrives once that wait is over, and **Sync now** in
  Sync setup works at once. With the app closed, it checks every 15 minutes, the
  shortest interval Android allows, for up to 10 minutes at a time. Android
  delays the checks of apps that are rarely opened, unless you choose **Allow in
  the background**. If the folder was emptied, only **Sync now** downloads the
  Library again. If it's on an SD card that was taken out, syncing goes on once
  the card is back.
- **Manage library** opens the server's web UI in the app, already signed in,
  for importing, tagging and setup. As in the desktop app, it comes through a
  proxy on the phone (`crates/coversync-proxy`), which only the app can use.
  You can upload one or more files at once, but not a folder, which Android's
  WebView can't choose. A phone added with **Sync only** doesn't have it.

Building it takes 64-bit x86 Linux, a JDK, the Android SDK with its NDK (r28 or
later), and Rust's Android targets:

```sh
rustup target add aarch64-linux-android x86_64-linux-android
cd apps/android
./gradlew :app:installDebug :app:testDebugUnitTest
```

Gradle runs `build-rust.sh`, which builds `crates/coversync-ffi` and generates
its Kotlin bindings. The debug app has its own ID, name, and folder
(`Music/Coversync debug`), so it can be installed alongside a release. A release
build is signed when `keystore.properties` (`storeFile`, `storePassword`,
`keyAlias`, `keyPassword`) or the matching `RELEASE_*` environment variables
provide a key.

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
   `git tag v0.2.3 && git push origin v0.2.3` (or trigger `.github/workflows/release.yml`
   via `workflow_dispatch` with a `tag` input). For an Arch packaging rebuild
   without a new upstream version, push a `vX.Y.Z-N` tag (for example
   `v0.2.3-2`), which overrides `pkgrel` and does not mark the release as latest.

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
