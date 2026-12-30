# yt-download

Headless Rust download manager for macOS. Build with Cargo and a sibling
`../frontload` checkout. Put yt-dlp, ffmpeg and ffprobe on PATH.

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
The external media tools above are still needed.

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

Queue operations can block on disk, and `yt_download::inspect(url)` can
block on the network. Keep these on a background thread. Join the runner
off the UI thread and read a final snapshot even on failure. The runner
drains runnable jobs and exits. Dropping the handle does not stop downloads.
See [the library example](src/lib.rs) and [consumer tests](tests/library.rs).

## Controls

Run these in a second terminal. Use the numeric ID printed by add.

```sh
./target/debug/yt-download queue list
./target/debug/yt-download queue pause 1
./target/debug/yt-download queue resume 1
./target/debug/yt-download queue cancel 2
./target/debug/yt-download queue retry 2
./target/debug/yt-download queue again 3
```

The runner drains the queue and exits when idle. Start it again after
adding or resuming jobs if it has exited. The worker limit defaults to two
and accepts 1–16. List shows job ID, state, engine, destination, then
yt-dlp's current transfer bytes, total bytes, bytes/second and ETA in seconds
when available. These numbers can reset between audio and video.

Pause and cancel stop the child process group and preserve staging files.
Resume requeues paused jobs. Retry requeues failed or cancelled jobs.
Continuing from the last byte depends on yt-dlp and the server. HLS and
DASH downloads fetch four segments at once, and a segment that stays
unavailable fails the job instead of leaving a gap. After a
crash, rerun the queue once any surviving child has released its lease.
The runner reclaims interrupted jobs. Output goes into a private sibling
directory until ffprobe finds an audio or video stream. Publication requires
hard links and refuses existing destinations. Keep staging directories
until completion, including when archive recording fails.

Queue state lives in `~/.config/yt-download/queue.json` or the directory
selected by `YT_DOWNLOAD_HOME`. State changes use a file lock and atomic
replacement. The queue is local to this machine.

## Metadata

yt-dlp downloads are tagged with the title, description, chapters, date and
source URL, plus actors, keywords, channel, and the extractor, ID and slug.
Tags the site does not provide are left out. The set is built in, since
downloads ignore yt-dlp's own metadata settings. Native jobs are not tagged.

Every yt-dlp download is saved as MKV, whatever the site serves. English
subtitles are embedded when the site has them, but not automatic captions.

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

The default yt-dlp backend uses its normal partial files, format selection
and MKV remuxing. It does not yet produce portable Frontload checkpoints.
The experimental native backend accepts `queue add URL FILE.mkv --native`
only for the single-input loopback MKV fixtures. The separate-stream native
experiment still uses the original pair command. See [TASKS.md](TASKS.md)
for limitations and [PROPOSAL.md](PROPOSAL.md) for the planned app.

```sh
python3 -B tests/manager.py
python3 -B tests/portable.py
python3 -B tests/paired.py
```

These tests use isolated synthetic media and loopback HTTP. The manager
test needs an importable yt_dlp in the helper environment.

## Figleaf desktop client

On macOS with the sibling `../figleaf` checkout, run
`cargo run --features ui --bin yt-download-ui`. The window shares the CLI
queue. Run (Command-R) starts existing jobs. Paste URL (Command-V) reads
one link and inspects its formats in the background. Choose Best available
or a specific stream, then choose an MKV destination. Video-only streams
are paired with the best audio when available. The queue starts with two workers.

The up and down arrows move the highlight. Return runs the highlighted
download's main action: Pause, Resume, Retry, Get again or Reveal. Delete
cancels it. Space shows its source host, format, progress, destination and
errors, and Space or Escape returns to the queue. The commands along the
bottom can also be clicked. Click a row to highlight it, click it again for
details, or point at it for its buttons.

The look follows the Figma design named in `ui/view.rs`. New UI jobs cache available thumbnails
under the queue profile’s artwork directory. Older jobs and links without
artwork show a placeholder. Run `python3 -B tests/preview.py` to test
poster extraction, caching and missing artwork on loopback.
Cancelling a transfer (Delete or ×) stops it while retaining partial data. On hold
includes paused, cancelled, failed and previously archived items.

For synthetic offscreen empty, populated, filtered, format and inspector views, use
`cargo run --features ui --bin yt-download-ui -- --capture=/tmp/yt-download-views`.
This mode skips the event loop, clipboard and real queue.

## Chrome and Brave on macOS

1. Click **Browser** (Command-B) in the Figleaf client. It installs a private copy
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
standard system paths for yt-dlp, ffmpeg and ffprobe.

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
tools and librsvg (`rsvg-convert`) installed. This builds a locally signed
release in `/Applications/yt-download.app`. Run `cargo bundle` without
flags to build only. Use Browser again after each upgrade to update
the standalone native helper.

### Cookie Jar

With Cookie Jar selected, one send copies the site's cookies from the clicked
window into the jar, then queues the page. The extension needs access to
cookies on all sites for this, but reads only the site being sent. If the copy
fails, nothing is queued. A site with no cookies is sent as is. Choose Off to
send without cookies.

Writing the jar needs the separate `local.cookie_jar` native host, registered
to accept this extension's ID. yt-dlp's `--cookies` setting must point at the
same file. Each job uses its own temporary copy, so send again to refresh a
session. Run `node tests/extension.mjs` to check the combined flow. For a failed job, open
its details and choose Retry with Cookie Jar to reuse its destination. Pasted
links and jobs without a cookie choice use the jar too, so plain Retry works
after refreshing it.
Reload the unpacked extension after updating its files.
