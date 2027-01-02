# yt-download

Rust download manager for macOS. Build with Cargo and the Xcode command line
tools. Cargo fetches Frontload and frontload-containers at the same pinned
Git revision. The UI pins Figleaf separately. Put yt-dlp
on PATH for extraction and see [Archive](#archive) for Python configuration.
No FFmpeg, ffprobe or Frontload executable is required at runtime.

```sh
cargo build --locked
bin=./target/debug/yt-download
"$bin" queue inspect "$URL"
"$bin" queue add "$URL" "$HOME/Downloads/movie.mkv"
"$bin" queue add "$OTHER_URL" "$HOME/Downloads/other.mkv" --format 'bv*+ba/b' --cookies-from-browser chrome
"$bin" queue run 2
```

Use public, stable HTTP(S) page URLs for media you may download. The private
queue stores the submitted URL verbatim, including any query parameters.
Avoid signed links and secrets. Jobs and inspection use a temporary copy of
the cookie file set by yt-dlp's `--cookies`, if any. Pass
`--cookies-from-browser off` to send none. The queue stores the browser
selector, never a cookie export. Inspection prints metadata and
formats as two JSON lines. Each job handles one item.

## Embedding in a Rust application

Add `yt-download = { path = "../yt-download" }` under the client’s Cargo
dependencies. Import `yt_download` from Rust. The CLI is a client of this
same library. No CLI process, UI framework or async runtime is required.
The library uses the same installed yt-dlp extractor as the app.

```rust
use yt_download::{Action, Download, Manager};

let manager = Manager::open_default()?;
let changes = manager.subscribe();
let id = manager.enqueue(Download::new(url, destination))?;
let runner = manager.spawn(2);
```

Keep the manager and runner handle in application state. Use
`Manager::open(directory)` for a separate profile. Read `manager.snapshot()?`
initially and again when `changes` signals. Each snapshot includes job IDs,
states, destination, title, numeric progress, publication status and errors.
Notifications coalesce and cover the manager and its clones. Refresh
separately for edits from another process. Use `manager.control(id, Action::Pause)?`
or the corresponding Resume, Cancel, Retry or Again action.
`manager.log(id)?` reads a job's cleaned log. `manager.clear(&ids)?` marks jobs
that are over as `cleared` in their snapshots, and `manager.remove(id)?` forgets a job
that is not waiting or running, and keeps its movie.

Queue operations can block on disk, and `yt_download::inspect(url)` can
block on the network. Keep these on a background thread. Join the runner
off the UI thread and read a final snapshot even on failure. The runner
drains runnable jobs and exits. Dropping the handle does not stop downloads.
See [the library example](src/lib.rs) and [consumer tests](tests/library.rs).

## Controls

Run these in a second terminal. Use the numeric ID printed by add.

```sh
./target/debug/yt-download queue list
./target/debug/yt-download queue history
./target/debug/yt-download queue pause 1
./target/debug/yt-download queue resume 1
./target/debug/yt-download queue cancel 2
./target/debug/yt-download queue retry 2
./target/debug/yt-download queue again 3
```

The runner drains the queue and exits when idle. Start it again after
adding or resuming jobs if it has exited. The worker limit defaults to two
and accepts 1–16. List shows job ID, state, engine, destination, then
current transfer bytes, total bytes, bytes/second and ETA in seconds
when available. History also lists cleared jobs. These numbers can reset between audio and video.

Pause and cancel stop extraction or signal the Rust workers. A blocking read
or container operation can take time to return. Resume requeues paused jobs.
Retry requeues failed or cancelled jobs. Direct HTTP resumes compare length,
response validators and up to 4096 overlapping bytes. A server that ignores a
range starts the transfer over. HLS and DASH fetch up to four segments at
once and commit them in order. A changed list of segment URLs starts over.
A missing segment fails the job after retries. After a
crash, rerun the queue once any surviving child has released its lease.
The runner reclaims interrupted jobs. Output goes into a private sibling
directory until Frontload checks the layout and finds packets in every
audio and video track. Publication
refuses existing destinations. It hard-links the movie, or moves it on
volumes without hard links such as exFAT. Keep staging directories
until completion, including when archive recording fails.

Queue state lives in `~/.config/yt-download/queue.json` or the directory
selected by `YT_DOWNLOAD_HOME`. State changes use a file lock and atomic
replacement. The queue is local to this machine.

## Metadata

Select a download to see its scrollable **Metadata** tab during the transfer.
**Log** switches back to progress messages. **Copy JSON** copies the document
also returned by `manager.metadata(id)?`. It lives in `metadata-ID.json` beside
the queue so progress updates do not rewrite potentially large format lists.

Frontload writes that document to the Matroska `YT_DLP_METADATA` tag, preserving
nested formats, chapter data, counts and site-specific fields. It also writes
chapters, the segment title and ordinary tags for players, including description,
date, source page, cast, keywords, channel and extractor IDs. The app excludes
empty fields, private extractor internals, cookies, request headers, signed
media locations and fragment instructions. Page links retain only selected
public identifiers in their query strings. Remember that public descriptions
and channel names travel with the movie. The original submitted URL remains
in the local queue. The separate portable fixture backend does not add tags.

English text subtitle tracks are embedded as SubRip when available. The
app skips automatic captions. ImageIO processes poster images and saves
JPEG previews. For MKV artwork without a poster, Frontload wraps a sync
sample in a temporary MP4 for AVFoundation. Codec support depends on macOS.

## Archive

The runner queries yt-dlp's Python configuration for the archive setting
from its current working directory. The download commands ignore other
user settings. The helper tries the Python interpreter in the yt-dlp
launcher, then python3 if no interpreter is identified. With a standalone
binary, set `YT_DOWNLOAD_PYTHON` to a Python with yt_dlp installed or set
`YT_DOWNLOAD_ARCHIVE` to the archive path. An empty override disables it.
An unavailable helper fails the job explicitly.

An archive hit sets Archived. Use again to download anyway. After publication
the runner locks the archive, checks again and appends the canonical ID once.
If this fails, repair access to the original archive path and retry the job.
Recording resumes without contacting the site. Concurrent jobs for the same
media can both transfer before either has recorded completion.

## Engines and tests

The default backend keeps its existing `YtDlp` queue name for compatibility.
yt-dlp runs in simulation mode to resolve the page and formats. Rust fetches
the selected streams, subtitles and artwork over HTTP(S). Frontload copies
Matroska/WebM, remuxes MP4/MOV and supported MPEG-TS, and interleaves separate
streams without re-encoding. Reserve space for the source files, temporary
remuxes and final MKV. No external merger runs as a fallback.

Finite unencrypted HLS and explicit DASH fragments are supported. Live streams,
encrypted or discontinuous HLS, changing initialization segments and DASH
byte-range fragments are unsupported. Unsupported tracks can fail a job.
Existing yt-dlp partial files are not imported. Normal job staging is local
to the queue and does not yet use portable Frontload checkpoints.
The experimental native backend accepts `queue add URL FILE.mkv --native`
only for the single-input loopback MKV fixtures. The separate-stream native
experiment still uses the original pair command. See [TASKS.md](TASKS.md)
for limitations and [PROPOSAL.md](PROPOSAL.md) for the planned app.

```sh
python3 -B tests/manager.py
python3 -B tests/streams.py
python3 -B tests/subtitles.py
python3 -B tests/portable.py
python3 -B tests/exfat.py
python3 -B tests/paired.py
```

These tests use isolated synthetic media and loopback HTTP. FFmpeg and
ffprobe generate the fixtures and independently check the outputs.
`tests/streams.py` puts failing substitutes for both and the Frontload CLI
on the worker PATH and checks they are never called. The manager
test needs an importable yt_dlp in the helper environment.

## Figleaf desktop client

On macOS, run
`cargo run --features ui --bin yt-download-ui`. The window shares the CLI
queue. Waiting downloads start by themselves, two at a time.

Click a download to show its preview beside the queue. Finished videos
start muted when the first frame loads quickly and the app has enough time
to draw at the video’s frame rate. Otherwise, click the picture to start.
Click again to pause or resume. The title and source stay below the video.
Move the pointer over the picture to seek or unmute.

Double-click the video to fill the screen without interrupting playback.
Move the pointer to the bottom for playback controls. In fullscreen, Space
pauses or resumes playback. Double-click again or press Escape to return
to the preview.

Selecting another download or hiding the preview stops playback.
The button at the top right, Space or Escape hides the preview.

Inline playback uses Homebrew’s libmpv 2 (`brew install mpv`). The app loads
it when you preview a finished download. **Open** and Return still use your default
player, including when libmpv is unavailable.

| Key | Does |
|---|---|
| Up, Down or K, J | Select a download, or a format while adding a link |
| Return | Pause, Resume, Retry, Download again or Open |
| Space | Show or hide the preview, or tick **Always choose this quality** while adding a link |
| L, H | Show the preview, or hide it to go back to the queue |
| Escape | While adding a link, download it with the defaults. Otherwise hide the preview, then leave the history |
| Delete | Cancel an unfinished download, delete the entry of any other |
| Command-V | Save the link on the clipboard, then offer its formats |
| Command-R | Show a finished download in Finder |
| Command-Y | Show the history, or go back to the downloads |
| Command-B | Set up the browser extension |
| Command-, | Open Settings |

A link's formats are listed by resolution, best first, then audio only.
Video is paired with the best audio. The app remembers the last format and
folder. A pasted link is saved in the queue before anything else happens, and only you
can remove it. If you back out of the choice, close the app, paste another link
or the link cannot be read yet, it downloads with the defaults: the quality
you always choose, the best with that setting on, or else the size used last time. A folder that is gone is replaced
by the last one that worked, or Downloads. Cancelling keeps partial data, so trying again can continue from it.
Deleting an entry also deletes its partial data, log and artwork, but never the
saved movie.

Right-click a download for **Delete**, **Reveal** (in Finder) and, if Bonbon is
installed, **BonBon** to reveal the movie there. Delete cancels a download that
is still going.

Finished, cancelled and already saved downloads share the Finished list, each
with its status. **Clear** above it only hides them. **View → History** lists
every download that was not deleted, cleared or not. Cancelled ones keep their
partial data there, and trying one again puts it back in the queue.

**Settings**, in the yt-download menu, has three checkboxes:

- **Automatically select highest quality** (off at first) adds a link in its best
  format as soon as it has been read, saved in the last folder used. Otherwise
  the app offers the formats, with the one used last time chosen.
- **Always choose** one quality is turned on by ticking **Always choose this
  quality** while adding a link. Later links, and those sent from the browser,
  then use it without asking. A video without it gets the next one down, or the
  smallest above it if there is none. Untick it here to be asked again.
- **Automatically start new downloads** (on at first) starts what you add here or
  send from the browser. Otherwise it is added paused, until you press Return.

They are kept in `settings.json` beside the queue.

When a site wants a sign-in, the preview offers to retry with the sign-in from
Safari, Chrome, Brave or Firefox, or with Cookie Jar. macOS lets the app read
Safari's only with Full Disk Access.

The log combines cleaned extractor messages with the app's own progress updates. It is kept in `logs` in the queue profile and is readable only
by you. Artwork is kept beside it. A finished download without artwork uses a
frame of the movie.

The window is drawn with figleaf from the Figma design named in
[ui/design/mod.rs](ui/design/mod.rs), whose modules figleaf's exporter wrote.
Do not edit them. `ui/view.rs` arranges them. See the
[static UI cache benchmark](tests/preview-performance.md) and the
[decoder and texture upload benchmark](tests/upload-performance.md)
for paired measurements with the preview playing and the queue visible.

Run `python3 -B tests/preview.py` to test artwork on loopback and
`python3 -B tests/playback.py` for inline video and audio-only playback with
silent output. Set `PLAYER_CAPTURE` to an existing empty directory to save
offscreen player screenshots during the playback test. To draw every
screen offscreen with made-up downloads, use
`cargo run --features ui --bin yt-download-ui -- --capture=/tmp/yt-download-views`.
This mode skips the event loop, clipboard and real queue.

## Chrome and Brave on macOS

1. Press Command-B in the Figleaf client, or click **Set up browser** while the
   queue is empty. It installs a private copy
   of the helper and extension under `~/Library/Application Support/yt-download`,
   registers the native host for Chrome and Brave, and opens the extension
   folder. The CLI equivalent is `target/debug/yt-download-ui --setup-browser`.
2. Open `chrome://extensions` or `brave://extensions`, enable Developer mode,
   choose **Load unpacked** and select the opened folder named `extension`.
   Keep this directory in place. After updating the app, repeat setup and
   reload the extension in the browser.
3. Open a video page, click the extension and choose **Send to yt-download**.
   The context menu also sends pages or links. Its badge shows OK, DUP for
   an active duplicate, or ! on failure.

Browser sends use the default queue, best available format and a numbered
MKV in ~/Downloads. Sending starts a background queue run, including other
queued jobs. Open the app to check progress or retry. A queued response
confirms submission only. The helper searches ~/.local/bin, Homebrew and
standard system paths for yt-dlp.

Cookies default to Cookie Jar, described below. To have yt-dlp read a browser
profile instead, select Chrome or Brave and enter the last component of Profile Path from chrome://version or brave://version
(Default or Profile N). This setting persists for subsequent sends, including
the context menu, until switched off. yt-dlp reads the selected profile
locally and macOS may ask for Keychain access. The queue stores the page URL, so send stable page links and
avoid signed media URLs or credentials in query strings.

Run `python3 -B tests/browser.py` after building the UI to check registration,
framing and queue submission in a temporary home with downloads locked.

## Install the macOS application

Run `cargo bundle --install` from this checkout with Xcode command line
tools installed. This builds a locally signed
release in `/Applications/yt-download.app`. Run `cargo bundle` without
flags to build only. Press Command-B again after each upgrade to update
the standalone native helper.

**Update** in the Dock menu, or in the yt-download menu, runs the same command in
`~/src/yt-download`, shows its progress, then quits the app and opens the new copy. It builds
the checkout as it is, without pulling. The Dock menu has it while the app is closed too. The
output goes to `~/Library/Logs/yt-download-update.log`
([dock-update](https://github.com/monomadic/dock-update)).

### Cookie Jar

With Cookie Jar selected, one send copies the site's cookies from the clicked
window into the jar, then queues the page. The extension needs access to
cookies on all sites for this, but reads only the site being sent. If the copy
fails, nothing is queued. A site with no cookies is sent as is. Choose Off to
send without cookies.

Writing the jar needs the separate `local.cookie_jar` native host, registered
to accept this extension's ID. yt-dlp's `--cookies` setting must point at the
same file. Each job uses its own temporary copy, so send again to refresh a
session. Run `node tests/extension.mjs` to check the combined flow. For a failed job, show
its preview, then choose another browser and Cookie Jar to reuse its destination. Pasted
links and jobs without a cookie choice use the jar too, so plain Retry works
after refreshing it.
Reload the unpacked extension after updating its files.
