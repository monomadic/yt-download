//! The window: the queue, and beside it a preview of one download with its log.
//! The pieces come from the Figma design through `design`; this file decides
//! where they go, what they say and what a click on them does.
use crate::{
    clock,
    design::{self, *},
    player::{Autoplay, Control, Playback, Player},
    preview::{self, Draft},
};
use figleaf::{
    Canvas, Clip, Color, Composite, Error, Image, ImagePaint, ImageScaleMode, Paint, Pattern, Rect,
    Shadow, Shape, Text, Transform, hex, hexa,
    paint::{Align, Item, StrokeAlign},
    text::{Backend, TextTruncation},
};
use std::{collections::HashMap, path::PathBuf, rc::Rc, time::Instant};
use yt_download::{Action, Browser, LogLine, Snapshot, State::*};

// The design's colour tokens.
/// With opacity: the desktop shows faintly through the window.
const WINDOW: u32 = 0x080010f0;
const QUEUE_TINT: u32 = 0xffffff0a;
const PREVIEW_TINT: u32 = 0xc800ff0a;
const RAISED: u32 = 0x100120;
pub(crate) const CONTROL: u32 = 0x41424b;
const CONTROL_HOVER: u32 = 0x5a5b67;
const LINE: u32 = 0x393a42;
const TRACK: u32 = 0x4a4b55;
pub(crate) const PRIMARY: u32 = 0xf6f6fb;
pub(crate) const SECONDARY: u32 = 0xafb1bd;
const TERTIARY: u32 = 0x858894;
const ACCENT: u32 = 0xf6ff00;
const ACCENT_HOVER: u32 = 0xfaff75;
const ON_ACCENT: u32 = 0x1a0a00;
const DANGER: u32 = 0xff8c84;
// Font slots, as `gpu` loads them.
pub(crate) const REGULAR: usize = 0;
const SEMIBOLD: usize = 1;
const MEDIUM: usize = 2;
/// Height of the header, which doubles as the window's title bar.
pub const HEADER: f32 = 52.;
pub const FULLSCREEN_CONTROLS_ZONE: f32 = 60.;
const FOOTER: f32 = 44.;
const NOTICE: f32 = 40.;
const CHOICE: f32 = 36.;
// File actions, four facts, inspector tabs and scrollable rows below the player.
const FILE_DETAILS: f32 = 238.;
const COMPACT_FILE_DETAILS: f32 = 180.;
/// Log lines measured for each frame. Scrolling reaches the last this many.
const LINES: usize = 400;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    /// Read the link on the clipboard.
    Paste,
    /// Install the browser extension.
    Setup,
    /// Select a download and show its preview.
    Select(u64),
    /// Show or hide the preview.
    Toggle,
    /// Stop choosing, and download the link with the defaults.
    Defaults,
    /// Cancel the link being added. It stays in the list.
    Discard,
    Choose(usize),
    /// Whether to use the chosen quality for every link from now on.
    Always,
    Folder,
    Download,
    Control(u64, Action),
    /// Delete a download's entry. Its movie stays.
    Remove(u64),
    /// Hide everything listed as finished. It stays in the history.
    Clear,
    Playback(u64),
    Seek(u64),
    Mute(u64),
    Open(u64),
    Reveal(u64),
    /// Reveal in Bonbon.
    Bonbon(u64),
    /// List every download that was not deleted, or go back.
    History,
    Details(bool),
    CopyMetadata,
    /// Copy the log.
    Copy,
    /// Offer other browsers' sign-ins.
    Browsers,
    /// Clear the message.
    Dismiss,
}
/// A link being added.
#[derive(Default)]
pub struct Adding {
    /// Whether the preview was already showing.
    pub preview: bool,
    /// The download the link was saved as.
    pub id: Option<u64>,
    pub host: String,
    pub log: Vec<LogLine>,
    pub draft: Option<Draft>,
    pub choice: usize,
    pub always: bool,
    first: usize,
}
impl Adding {
    pub fn new(preview: bool) -> Self {
        Self {
            preview,
            ..Self::default()
        }
    }
}
/// Only an inline video frame has a base. Other views use a single pass.
#[derive(PartialEq)]
pub struct Frame {
    pub base: Option<Rc<Canvas>>,
    pub live: Canvas,
}

struct PreviewLayout {
    progress: Canvas,
    base: Rc<Canvas>,
    window: [f32; 2],
    minute: u64,
    id: u64,
    pixels: [u32; 2],
    art: Rect,
    hits: usize,
}

#[derive(Default)]
pub struct View {
    layout: Option<PreviewLayout>,
    /// The downloads listed now.
    pub jobs: Vec<Snapshot>,
    /// Those, and the cleared ones.
    all: Vec<Snapshot>,
    /// Whether cleared downloads are listed too.
    pub history: bool,
    pub covers: HashMap<u64, Image>,
    pub picture: Option<(u64, Image)>,
    pub player: Option<Player>,
    pub fullscreen: bool,
    pub autoplay: Autoplay,
    pub scrubbing: bool,
    seek: (f32, f32),
    pub sizes: HashMap<u64, u64>,
    pub log: Option<(u64, Vec<LogLine>)>,
    pub inspector: crate::metadata::Inspector,
    /// The selected download, which the keys and the preview follow.
    pub cursor: Option<u64>,
    pub preview: bool,
    pub adding: Option<Adding>,
    /// Whether the failed download's other browsers are listed.
    pub browsers: bool,
    pub folder: PathBuf,
    pub last_format: Option<String>,
    pub message: String,
    pub mouse: (f32, f32),
    pub now: u64,
    hits: Vec<(Rect, Hit)>,
    /// How far the queue is scrolled, and how far it can be.
    offset: (f32, f32),
    queue_height: f32,
    /// Bring the selected row into view on the next frame.
    follow: bool,
    /// How far the log is scrolled up from its newest line, and how far it can be.
    log_offset: (f32, f32),
    format_scroll: f32,
    split: f32,
}

/// 606 MB, 1.2 GB
fn bytes(n: u64) -> String {
    let mut v = n as f64;
    for unit in ["B", "KB", "MB"] {
        if v < 999.5 {
            return format!("{v:.0} {unit}");
        }
        v /= 1000.;
    }
    if v < 999.5 {
        format!("{v:.1} GB")
    } else {
        format!("{:.1} TB", v / 1000.)
    }
}
/// 8.4 MB/s
fn speed(n: f64) -> String {
    if n < 1e6 {
        format!("{:.0} KB/s", n / 1e3)
    } else {
        format!("{:.1} MB/s", n / 1e6)
    }
}
fn left(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds} sec left"),
        60..3600 => format!("{} min left", (seconds + 30) / 60),
        _ => format!("{} hr {} min left", seconds / 3600, seconds / 60 % 60),
    }
}
fn name(j: &Snapshot) -> String {
    j.title.clone().unwrap_or_else(|| {
        let file = j.destination.file_stem().unwrap_or_default();
        file.to_string_lossy().into()
    })
}
fn host(j: &Snapshot) -> String {
    let host = j.source_host.as_deref().unwrap_or("");
    host.strip_prefix("www.").unwrap_or(host).into()
}
/// Resolution and codec, from yt-dlp's "1920x1080 · avc1.64 · aac".
fn format(j: &Snapshot) -> Option<String> {
    let found = j.resolved_format.as_deref()?;
    let mut parts = found.split(" · ");
    let size = parts.next()?;
    let height = size
        .split_once(['x', '×'])
        .and_then(|(_, h)| h.parse::<u32>().ok());
    Some(match (height, parts.next()) {
        (Some(h), Some(codec)) => format!("{h}p {}", preview::codec(codec)),
        (Some(h), None) => format!("{h}p"),
        _ => size.into(),
    })
}
fn folder(path: &std::path::Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match home.as_deref().and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}
fn saved_in(j: &Snapshot) -> String {
    folder(j.destination.parent().unwrap_or(&j.destination))
}
fn join(parts: &[Option<String>]) -> String {
    let parts: Vec<_> = parts.iter().flatten().filter(|s| !s.is_empty()).collect();
    parts
        .iter()
        .map(|s| s.as_str())
        .collect::<Vec<_>>()
        .join("  ·  ")
}
fn fraction(j: &Snapshot) -> Option<f32> {
    let p = j.progress?;
    let total = p.total.filter(|n| *n > 0)?;
    Some((p.bytes as f32 / total as f32).min(1.))
}
/// Whether the row shows a progress bar.
fn moving(j: &Snapshot) -> bool {
    matches!(j.state, Running | Recording) || (j.state == Paused && fraction(j).is_some())
}
fn time_left(j: &Snapshot) -> String {
    match (j.state, fraction(j), j.progress.and_then(|p| p.eta_seconds)) {
        (Paused, ..) => "Paused".into(),
        (Recording, ..) => "Finishing".into(),
        (_, Some(f), _) if f >= 1. => "Finishing".into(),
        (_, _, Some(eta)) => left(eta),
        (_, Some(f), None) => format!("{:.0}%", f * 100.),
        _ => "Starting".into(),
    }
}
/// 412 of 606 MB
fn transferred(j: &Snapshot) -> String {
    let Some(p) = j.progress else {
        return String::new();
    };
    let done = bytes(p.bytes);
    let Some(total) = p.total.map(bytes) else {
        return done;
    };
    match (done.split_once(' '), total.split_once(' ')) {
        (Some((n, a)), Some((_, b))) if a == b => format!("{n} of {total}"),
        _ => format!("{done} of {total}"),
    }
}
const GROUPS: [&str; 3] = ["In progress", "Needs attention", "Finished"];
/// The section that Clear empties.
const FINISHED: usize = 2;
/// The section a download is listed under.
fn group(j: &Snapshot) -> usize {
    match j.state {
        Running | Queued | Paused | Recording => 0,
        Failed => 1,
        Done | Cancelled | Archived => FINISHED,
    }
}
/// Why a download failed: in a few words, what to do about it, and whether
/// signing in may help.
fn trouble(j: &Snapshot) -> (String, String, bool) {
    let host = match host(j) {
        h if h.is_empty() => "The site".into(),
        h => h,
    };
    let error = j.error.as_deref().unwrap_or("");
    let can = j.backend == yt_download::Backend::YtDlp && !j.published;
    if can && error.starts_with("Site requires sign-in") {
        (
            format!("{host} needs you to sign in"),
            format!("yt-download can use your {host} sign-in from your browser."),
            true,
        )
    } else if can && (error.contains("403") || error.contains("account does not have access")) {
        (
            format!("{host} refused this download"),
            "A sign-in from your browser may help.".into(),
            true,
        )
    } else if can && error.contains("Safari") {
        (
            "macOS blocked access to Safari's sign-ins".into(),
            "Allow yt-download under Full Disk Access in System Settings, or choose another browser."
                .into(),
            true,
        )
    } else if can && error.contains("cookies") {
        (
            "Your browser's sign-in could not be read".into(),
            "Choose another browser, or check that you are signed in there.".into(),
            true,
        )
    } else if error.is_empty() || error.starts_with("yt-dlp") && error.contains("failed") {
        (
            "The download did not finish".into(),
            "The log shows what happened. Trying again continues from where it stopped.".into(),
            false,
        )
    } else {
        (
            error.trim_end_matches('.').into(),
            "The log shows what happened.".into(),
            false,
        )
    }
}
/// What Return does to a download.
fn primary(j: &Snapshot) -> Option<(&'static str, Hit)> {
    let id = j.id;
    Some(match j.state {
        Running | Queued => ("Pause", Hit::Control(id, Action::Pause)),
        Paused => ("Resume", Hit::Control(id, Action::Resume)),
        Failed => ("Retry", Hit::Control(id, Action::Retry)),
        Cancelled => ("Try again", Hit::Control(id, Action::Retry)),
        Archived => ("Download again", Hit::Control(id, Action::Again)),
        Done => ("Open", Hit::Open(id)),
        Recording => return None,
    })
}
/// What Delete does to a download.
fn discard(j: &Snapshot) -> Option<(&'static str, Hit)> {
    Some(match j.state {
        Running | Queued | Paused => ("Cancel", Hit::Control(j.id, Action::Cancel)),
        Recording => return None,
        _ => ("Delete", Hit::Remove(j.id)),
    })
}

fn block(c: &mut Canvas, r: Rect, color: u32) {
    c.shape(Shape::rect(r).fill(hex(color)));
}
fn near(a: Color, b: Color) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.01)
}
/// Draw one exported piece at a place, swapping some of its colours.
fn put<const N: usize>(
    c: &mut Canvas,
    at: [f32; 2],
    colors: &[(u32, u32)],
    draw: impl FnOnce(&mut Canvas) -> Result<[Rect; N], Error>,
) -> [Rect; N] {
    let mut piece = Canvas::new();
    let boxes = draw(&mut piece).expect("the design's own layout solves");
    let swap = |color: Color| {
        let to = colors.iter().find(|(from, _)| near(hex(*from), color));
        to.map(|(_, to)| hex(*to))
    };
    if colors.is_empty() {
        c.append_at(piece, at);
    } else {
        append_edited(c, at, &piece, |item| {
            match item {
                Item::Text(t) => t.color = swap(t.color).unwrap_or(t.color),
                Item::Shape(s) => {
                    if let Some(stroke) = &mut s.stroke {
                        stroke.color = swap(stroke.color).unwrap_or(stroke.color);
                    }
                    for fill in s.fills.iter_mut().chain(s.stroke_paints.iter_mut()) {
                        if let Paint::Solid(color) = fill {
                            *color = swap(*color).unwrap_or(*color);
                        }
                    }
                }
                _ => {}
            }
            true
        });
    }
    boxes.map(|r| r.translate(at))
}
/// Text on one line, cut short with an ellipsis if it is too long.
fn label(r: Rect, s: &str, color: u32, size: f32, font: usize) -> Text {
    Text::new(s, r)
        .font(font)
        .size(size, r.h)
        .color(hex(color))
        .wrap()
        .max_lines(1)
        .text_truncation(TextTruncation::Ending)
}
/// Resize the exported sample fill, keeping its track clip. Its glow is for the
/// row under the pointer or selected, and the preview. Paused never glows.
fn transfer_progress<const N: usize>(
    c: &mut Canvas,
    at: [f32; 2],
    track: usize,
    job: &Snapshot,
    glow: bool,
    draw: impl FnOnce(&mut Canvas) -> Result<[Rect; N], Error>,
) {
    let mut piece = Canvas::new();
    let boxes = draw(&mut piece).expect("the design's own layout solves");
    let width = boxes[track].w * fraction(job).unwrap_or_default();
    append_edited(c, at, &piece, |item| {
        if let Item::Shape(shape) = item
            && matches!(shape.fills.first(), Some(Paint::Solid(color)) if near(*color, hex(ACCENT)))
        {
            if width <= 0. {
                return false;
            }
            shape.rect.w = width;
            if job.state == Paused {
                shape.fills = vec![Paint::Solid(hex(SECONDARY))];
            }
            if !glow || job.state == Paused {
                shape.shadows.clear();
            }
        }
        true
    });
}

/// Apply runtime overrides without editing the generated Figleaf modules.
fn append_edited(c: &mut Canvas, at: [f32; 2], piece: &Canvas, edit: impl Fn(&mut Item) -> bool) {
    let mut out = Canvas::new();
    for mut item in piece.items().iter().cloned() {
        if !edit(&mut item) {
            continue;
        }
        match item {
            Item::Shape(shape) => {
                out.shape(shape);
            }
            Item::Text(t) => {
                out.text(t);
            }
            Item::Masked(m) => {
                out.masked(m.mask, m.content);
            }
            Item::Composite(composite) => {
                out.composite(composite);
            }
        }
    }
    c.append_at(out, at);
}

/// A full-width dashed vector can exceed Figleaf's 256-region limit.
/// Paint the exported fill once, then tile the straight segments of its border.
fn row_highlight(c: &mut Canvas, r: Rect, failed: bool) {
    let mut ends = Canvas::new();
    let size = Some([28., r.h]);
    if failed {
        row_error::draw_selection(&mut ends, size)
    } else {
        row_selected::draw_selection(&mut ends, size)
    }
    .expect("queue highlight layout");
    let Some(Item::Shape(style)) = ends.items().first() else {
        return;
    };
    let Some(stroke) = style.stroke else { return };
    let weight = style.stroke_weights.map_or(stroke.width, |w| w[0]);
    let mut fill = style.clone();
    fill.rect.w = r.w;
    fill.stroke = None;
    fill.stroke_paints.clear();
    fill.stroke_weights = None;
    c.shape(fill.transform(Transform::translation(r.x, r.y)));
    let mut border = style.clone();
    border.fills.clear();
    let mut corners = Canvas::new();
    corners.shape(border);
    for (left, x) in [(0., r.x), (16., r.x + r.w - 28.)] {
        let mut edge = corners.clone();
        edge.intersect_clip(Clip::rounded_rect(Rect::new(left, 0., 12., r.h), [0.; 4]));
        c.append_at(edge, [x, r.y]);
    }
    let mut tile = Canvas::new();
    tile.shape(Shape::rect(Rect::new(1., 0., 2., weight)).fill(stroke.color));
    let width = r.w - 24.;
    let period = width / (width / 4.).floor();
    let pattern = Pattern::new(tile, [4., weight]).spacing([period / 4. - 1., 0.]);
    for y in [r.y, r.y + r.h - weight] {
        let line = Rect::new(r.x + 12., y, width, weight);
        c.shape(Shape::rect(line).paint(Paint::Pattern(pattern.clone())));
    }
}

fn thumbnail(c: &mut Canvas, r: Rect, image: Option<&Image>, active: bool) {
    let mut shape = Shape::rect(r).radius(5.);
    if active {
        shape = shape
            .stroke(1., hexa(0xffffff66), StrokeAlign::Outside)
            .shadow(Shadow::inner(hexa(0xffffff3d), [0., 6.], 11.5).spread(5.))
            .shadow(Shadow::inner(hexa(0xffffffb0), [0., 3.], 3.5));
    }
    c.shape(match image {
        Some(img) => shape.paint(Paint::Image(ImagePaint::new(img.clone()))),
        None => shape.fill(hex(CONTROL)),
    });
}
impl View {
    fn contains(&self, r: Rect) -> bool {
        r.contains([self.mouse.0, self.mouse.1])
    }
    pub fn hit(&self) -> Option<Hit> {
        self.hits
            .iter()
            .find(|(r, _)| self.contains(*r))
            .map(|(_, h)| *h)
    }
    /// Make a place clickable. Returns whether the pointer is on it.
    fn target(&mut self, r: Rect, hit: Hit) -> bool {
        self.hits.push((r, hit));
        self.contains(r)
    }
    pub fn set_jobs(&mut self, jobs: Vec<Snapshot>) {
        self.all = jobs;
        self.list();
    }
    pub fn toggle_history(&mut self) {
        self.history = !self.history;
        self.list();
        self.offset.0 = 0.;
        self.follow = true;
    }
    /// The download whose row is under the pointer.
    pub fn entry(&self) -> Option<&Snapshot> {
        let id = self.hits.iter().find_map(|(r, hit)| match hit {
            Hit::Select(id) if self.contains(*r) => Some(*id),
            _ => None,
        })?;
        self.jobs.iter().find(|j| j.id == id)
    }
    /// Arrange the downloads to list.
    fn list(&mut self) {
        self.invalidate_layout();
        let listed = self.all.iter().filter(|j| self.history || !j.cleared);
        let mut jobs: Vec<_> = listed.cloned().collect();
        // Work in progress in the order it will run, everything else newest first.
        jobs.sort_by_key(|j| {
            let rank = match j.state {
                Running | Recording => 0,
                Queued => 1,
                _ => 2,
            };
            match group(j) {
                0 => (0, rank, j.id as i64),
                g => (g, 0, -(j.id as i64)),
            }
        });
        let here = |id: &u64| jobs.iter().any(|j| j.id == *id);
        self.covers.retain(|id, _| here(id));
        self.sizes.retain(|id, _| here(id));
        if !self.cursor.is_some_and(|id| here(&id)) {
            // Keep the place in the list when the selected download is removed.
            let at = self.jobs.iter().position(|j| Some(j.id) == self.cursor);
            let at = at.unwrap_or(0).min(jobs.len().saturating_sub(1));
            self.cursor = jobs.get(at).map(|j| j.id);
        }
        self.jobs = jobs;
        if let Some(p) = &self.player
            && !self
                .selected()
                .is_some_and(|j| j.id == p.id && j.state == Done && j.destination == p.path)
        {
            self.player = None;
        }
    }
    fn selected(&self) -> Option<&Snapshot> {
        self.jobs.iter().find(|j| Some(j.id) == self.cursor)
    }
    pub fn select(&mut self, id: u64) {
        if self.cursor != Some(id) {
            self.player = None;
            self.cursor = Some(id);
            self.browsers = false;
            self.log_offset.0 = 0.;
        }
        self.follow = true;
    }
    /// Move the selection, or the format choice while adding.
    pub fn step(&mut self, by: isize) {
        if let Some(a) = &mut self.adding {
            let last = a.draft.as_ref().map_or(0, |d| d.options.len() - 1);
            a.choice = a.choice.saturating_add_signed(by).min(last);
            // The list follows the choice when it is drawn.
            a.first = a.first.min(a.choice);
            return;
        }
        let Some(last) = self.jobs.len().checked_sub(1) else {
            return;
        };
        let at = self.jobs.iter().position(|j| Some(j.id) == self.cursor);
        let at = at.map_or(0, |i| i.saturating_add_signed(by).min(last));
        self.select(self.jobs[at].id);
    }
    /// Everything listed as finished, saved or not.
    pub fn finished(&self) -> Vec<u64> {
        let listed = self.jobs.iter().filter(|j| group(j) == FINISHED);
        listed.map(|j| j.id).collect()
    }
    pub fn enter(&self) -> Option<Hit> {
        if let Some(a) = &self.adding {
            return a.draft.as_ref().map(|_| Hit::Download);
        }
        primary(self.selected()?).map(|(_, h)| h)
    }
    pub fn space(&self) -> Option<Hit> {
        let some = !self.jobs.is_empty() || self.preview;
        if let Some(a) = &self.adding {
            return a.draft.as_ref().map(|_| Hit::Always);
        }
        some.then_some(Hit::Toggle)
    }
    /// Open the preview of the selected download. Never closes it.
    pub fn show_preview(&self) -> Option<Hit> {
        self.selected()?;
        (self.adding.is_none() && !self.preview).then_some(Hit::Toggle)
    }
    /// Back to the queue. Never opens the preview or cancels a link being added.
    pub fn hide_preview(&self) -> Option<Hit> {
        (self.adding.is_none() && self.preview).then_some(Hit::Toggle)
    }
    pub fn escape(&self) -> Option<Hit> {
        if self.adding.is_some() {
            Some(Hit::Defaults)
        } else if !self.message.is_empty() {
            Some(Hit::Dismiss)
        } else if self.preview {
            Some(Hit::Toggle)
        } else {
            self.history.then_some(Hit::History)
        }
    }
    pub fn delete(&self) -> Option<Hit> {
        if let Some(a) = &self.adding {
            return a.id.map(|_| Hit::Discard);
        }
        discard(self.selected()?).map(|(_, h)| h)
    }
    pub fn reveal(&self) -> Option<Hit> {
        let j = self.selected().filter(|_| self.adding.is_none())?;
        (j.state == Done).then_some(Hit::Reveal(j.id))
    }
    /// Scroll whatever is under the pointer.
    pub fn scroll(&mut self, by: f32) {
        if self.fullscreen {
            return;
        }
        if !self.preview || self.mouse.0 < self.split {
            self.offset.0 = (self.offset.0 + by).clamp(0., self.offset.1);
            return;
        }
        if let Some(a) = &mut self.adding
            && a.draft.is_some()
        {
            self.format_scroll += by / CHOICE;
            a.first = a
                .first
                .saturating_add_signed(self.format_scroll.trunc() as isize);
            self.format_scroll = self.format_scroll.fract();
        } else if self.adding.is_none()
            && self.inspector.id.is_some()
            && self.inspector.id == self.cursor
            && !self.inspector.log
        {
            self.inspector.scroll(by);
        } else {
            self.log_offset.0 = (self.log_offset.0 - by).clamp(0., self.log_offset.1);
        }
    }
    fn lines(&self) -> &[LogLine] {
        if let Some(a) = &self.adding {
            return &a.log;
        }
        match &self.log {
            Some((id, lines)) if Some(*id) == self.cursor => lines,
            _ => &[],
        }
    }
    pub fn log_text(&self) -> String {
        self.lines()
            .iter()
            .map(|l| format!("{}  {}\n", clock::seconds(l.at), l.text))
            .collect()
    }
    /// Width of the queue beside the preview: 320, 400 and 440 at the design's
    /// window widths of 800, 1040 and 1440.
    fn queue_width(w: f32) -> f32 {
        if w < 1040. {
            320. + (w - 800.).max(0.) / 3.
        } else {
            (400. + (w - 1040.) * 0.1).min(480.)
        }
    }
    /// Controller updates and input invalidate both the layout and its hit map.
    pub fn invalidate_layout(&mut self) {
        self.layout = None;
    }

    pub fn playback_frame(&mut self, w: f32, h: f32, text: &mut dyn Backend) -> Frame {
        if let Some(layout) = &self.layout
            && let Some(player) = &self.player
            && !self.fullscreen
            && layout.id == player.id
            && layout.window == [w, h]
            && layout.minute == self.now / 60
            && player
                .state
                .frame
                .as_ref()
                .is_some_and(|img| img.size == layout.pixels)
        {
            return self.video_frame();
        }
        self.draw(w, h, text)
    }

    fn video_frame(&mut self) -> Frame {
        let layout = self.layout.as_ref().unwrap();
        let (base, art, id) = (layout.base.clone(), layout.art, layout.id);
        let state = self.player.as_ref().unwrap().state.clone();
        let mut live = layout.progress.clone();
        draw_frame(&mut live, art, state.frame.as_ref());
        artwork_shadow(&mut live, art);
        // The transport is last in the hit map, including on the first frame.
        self.hits.truncate(layout.hits);
        self.video_targets(&mut live, art, id, Some(&state));
        Frame {
            base: Some(base),
            live,
        }
    }

    pub fn draw(&mut self, w: f32, h: f32, text: &mut dyn Backend) -> Frame {
        self.invalidate_layout();
        self.hits.clear();
        let mut c = Canvas::new();
        if self.fullscreen
            && let Some(player) = &self.player
        {
            let art = Rect::new(0., 0., w, h);
            let id = player.id;
            let state = player.state.clone();
            draw_frame(
                &mut c,
                art,
                state.frame.as_ref().or_else(|| self.poster(id)),
            );
            self.video_targets(&mut c, art, id, Some(&state));
            return Frame {
                base: None,
                live: c,
            };
        }
        let video = self.player.as_ref().and_then(|p| {
            let image = p.state.frame.as_ref()?;
            (self.preview
                && self.adding.is_none()
                && self
                    .selected()
                    .is_some_and(|j| j.id == p.id && j.state == Done))
            .then_some((p.id, image.size))
        });
        // Live transfer labels and bars do not overlap the rest of the row.
        // Separate them so a progress tick never invalidates the whole window.
        let mut progress = Canvas::new();
        // The only thing behind everything else, so nothing may paint it twice.
        c.shape(Shape::rect(Rect::new(0., 0., w, h)).fill(hexa(WINDOW)));
        self.header(&mut c, w, video.map(|_| &mut progress));
        let notice = if self.message.is_empty() { 0. } else { NOTICE };
        let (top, bottom) = (HEADER, h - FOOTER - notice);
        self.split = if self.preview {
            Self::queue_width(w)
        } else {
            w
        };
        let queue = Rect::new(0., top, self.split, bottom - top);
        let pane = Rect::new(self.split, top, w - self.split, queue.h);
        let video =
            video.map(|(id, pixels)| (id, pixels, Self::art_bounds(pane, Some(pixels), true)));
        let all = Rect { w, ..queue };
        c.shape(Shape::rect(all).fill(hexa(QUEUE_TINT)));
        if self.jobs.is_empty() && self.adding.is_none() {
            self.empty(&mut c, all, text);
        } else {
            self.queue(&mut c, queue, text, video.map(|_| &mut progress));
            if self.preview {
                c.shape(Shape::rect(pane).fill(hexa(PREVIEW_TINT)));
                self.pane(&mut c, pane, text, video.map(|(_, _, art)| art));
            }
        }
        if notice > 0. {
            self.notice(&mut c, Rect::new(0., bottom, w, notice), text);
        }
        self.footer(&mut c, w, h, text);
        if let Some((id, pixels, art)) = video {
            self.layout = Some(PreviewLayout {
                base: Rc::new(c),
                window: [w, h],
                minute: self.now / 60,
                id,
                pixels,
                art,
                progress,
                hits: self.hits.len(),
            });
            self.video_frame()
        } else {
            Frame {
                base: None,
                live: c,
            }
        }
    }
    fn header(&mut self, c: &mut Canvas, w: f32, progress: Option<&mut Canvas>) {
        // The window's close, minimise and zoom buttons sit left of the title.
        let r = Rect::new(104., 16., 200., 20.);
        let title = if self.history { "History" } else { "Downloads" };
        c.text(label(r, title, PRIMARY, 15., SEMIBOLD));
        if self.jobs.is_empty() && self.adding.is_none() {
            return;
        }
        let total: f64 = self
            .jobs
            .iter()
            .filter(|j| j.state == Running)
            .filter_map(|j| j.progress?.bytes_per_second)
            .sum();
        if total > 0. {
            let r = Rect::new(w - 264., 17., 200., 18.);
            let t = label(r, &speed(total), SECONDARY, 14., MEDIUM);
            progress
                .unwrap_or(c)
                .text(t.align(Align::End, Align::Start));
        }
        let at = [w - 48., 14.];
        let r = Rect::new(at[0], at[1], 28., 24.);
        let mut piece = Canvas::new();
        let hover = self.contains(r);
        if hover && self.adding.is_none() {
            piece.shape(Shape::rect(r).radius(7.).fill(hex(CONTROL)));
        }
        if self.preview {
            put(&mut piece, at, &[], |c| {
                toggle_on::draw_with_layout(c, None)
            });
        } else {
            put(&mut piece, at, &[], |c| {
                toggle_off::draw_with_layout(c, None)
            });
        }
        // The preview stays open while a link is being added.
        if self.adding.is_some() {
            c.composite(Composite::new(piece).opacity(0.4));
        } else {
            c.append_at(piece, [0., 0.]);
            self.target(r, Hit::Toggle);
        }
    }
    fn footer(&mut self, c: &mut Canvas, w: f32, h: f32, text: &mut dyn Backend) {
        let top = h - FOOTER;
        let mut commands: Vec<(&str, &str, Hit)> = vec![];
        if self.history && self.adding.is_none() {
            commands.push(("⌘Y", "Downloads", Hit::History));
        }
        if let Some(a) = &self.adding {
            if a.draft.is_some() {
                commands.push(("return", "Download", Hit::Download));
            }
            commands.push(("esc", "Use defaults", Hit::Defaults));
            if a.id.is_some() {
                commands.push(("delete", "Cancel", Hit::Discard));
            }
        } else if let Some(j) = self.selected() {
            if let Some((name, hit)) = primary(j) {
                commands.push(("return", name, hit));
            }
            let name = if self.preview {
                "Hide preview"
            } else {
                "Show preview"
            };
            commands.push(("space", name, Hit::Toggle));
            if let Some(hit) = self.reveal() {
                commands.push(("⌘R", "Show in Finder", hit));
            }
            if let Some((name, hit)) = discard(j) {
                commands.push(("delete", name, hit));
            }
        }
        let y = top + 12.;
        let width = |key: &str, name: &str, text: &mut dyn Backend| {
            let inputs = command::Inputs { key, label: name };
            command::selection_layout([None; 2], &inputs, [MEDIUM], text)
                .map_or(0., |boxes| boxes[0].w)
        };
        let add = ("⌘V", "Add link", Hit::Paste);
        let end = w - 20. - width(add.0, add.1, text);
        let mut x = 20.;
        let mut placed = vec![(end, add)];
        for command in commands {
            let wide = width(command.0, command.1, text);
            if x + wide + 20. <= end {
                placed.push((x, command));
            }
            x += wide + 20.;
        }
        for (x, (key, name, hit)) in placed {
            let wide = width(key, name, text);
            let r = Rect::new(x - 6., y - 6., wide + 12., 33.);
            let swap = if self.target(r, hit) {
                [(CONTROL, CONTROL_HOVER), (SECONDARY, PRIMARY)]
            } else {
                [(CONTROL, CONTROL); 2]
            };
            let inputs = command::Inputs { key, label: name };
            put(c, [x, y], &swap, |c| {
                command::draw_with_layout(c, [None; 2], &inputs, [MEDIUM], text)
            });
        }
    }
    /// A button whose right or left edge is at x. Returns its box.
    #[allow(clippy::too_many_arguments)]
    fn button(
        &mut self,
        c: &mut Canvas,
        [x, y]: [f32; 2],
        right: bool,
        kind: Kind,
        name: &str,
        hit: Hit,
        text: &mut dyn Backend,
    ) -> Rect {
        let (hug, font) = ([None; 2], [MEDIUM]);
        let size = match kind {
            Kind::Accent => {
                let i = button_accent::Inputs { label: name };
                button_accent::selection_layout(hug, &i, font, text)
            }
            Kind::Neutral => {
                let i = design::button::Inputs { label: name };
                design::button::selection_layout(hug, &i, font, text)
            }
            Kind::Small => {
                let i = button_small::Inputs { label: name };
                button_small::selection_layout(hug, &i, font, text)
            }
            Kind::Line => {
                let i = button_line::Inputs { label: name };
                button_line::selection_layout(hug, &i, font, text)
            }
        }
        .expect("the design's own layout solves")[0];
        let r = Rect::new(if right { x - size.w } else { x }, y, size.w, size.h);
        let swap = if self.target(r, hit) {
            [(CONTROL, CONTROL_HOVER), (ACCENT, ACCENT_HOVER)]
        } else {
            [(CONTROL, CONTROL); 2]
        };
        put(c, [r.x, r.y], &swap, |c| match kind {
            Kind::Accent => {
                let i = button_accent::Inputs { label: name };
                button_accent::draw_with_layout(c, hug, &i, font, text)
            }
            Kind::Neutral => {
                let i = design::button::Inputs { label: name };
                design::button::draw_with_layout(c, hug, &i, font, text)
            }
            Kind::Small => {
                let i = button_small::Inputs { label: name };
                button_small::draw_with_layout(c, hug, &i, font, text)
            }
            Kind::Line => {
                let i = button_line::Inputs { label: name };
                button_line::draw_with_layout(c, hug, &i, font, text)
            }
        });
        r
    }
    fn notice(&mut self, c: &mut Canvas, r: Rect, text: &mut dyn Backend) {
        block(c, r, RAISED);
        let y = r.y + 8.;
        let end = [r.x + r.w - 20., y];
        let b = self.button(c, end, true, Kind::Small, "Dismiss", Hit::Dismiss, text);
        let line = Rect::new(20., r.y + 11., b.x - 36., 18.);
        let message = self.message.clone();
        c.text(label(line, &message, PRIMARY, 12., REGULAR));
    }
    fn empty(&mut self, c: &mut Canvas, r: Rect, text: &mut dyn Backend) {
        let y = r.y + r.h / 2. - 43.;
        for (y, h, s, color, size, font) in [
            (
                y,
                22.,
                "Copy a video link, then paste it here",
                PRIMARY,
                20.,
                SEMIBOLD,
            ),
            (
                y + 26.,
                18.,
                "You can also send videos from your browser with the extension.",
                SECONDARY,
                12.,
                REGULAR,
            ),
        ] {
            let line = Rect::new(20., y, r.w - 40., h);
            c.text(label(line, s, color, size, font).align(Align::Center, Align::Start));
        }
        let mid = r.w / 2.;
        let y = y + 60.;
        // Measured first, so that the pair is centred.
        let mut scrap = Canvas::new();
        let before = self.hits.len();
        let a = self.button(
            &mut scrap,
            [0., y],
            false,
            Kind::Accent,
            "Paste link",
            Hit::Paste,
            text,
        );
        let b = self.button(
            &mut scrap,
            [0., y],
            false,
            Kind::Neutral,
            "Set up browser",
            Hit::Setup,
            text,
        );
        self.hits.truncate(before);
        let x = (mid - (a.w + 12. + b.w) / 2.).round();
        self.button(
            c,
            [x, y],
            false,
            Kind::Accent,
            "Paste link",
            Hit::Paste,
            text,
        );
        let x = x + a.w + 12.;
        self.button(
            c,
            [x, y],
            false,
            Kind::Neutral,
            "Set up browser",
            Hit::Setup,
            text,
        );
    }
    fn queue(
        &mut self,
        c: &mut Canvas,
        r: Rect,
        text: &mut dyn Backend,
        progress: Option<&mut Canvas>,
    ) {
        let (section_height, row_height) = if self.preview && r.h <= 384. {
            (24., 60.)
        } else {
            (30., 62.)
        };
        // Where everything goes, from the top of the list.
        let mut places: Vec<(f32, Result<usize, usize>)> = vec![];
        let mut y = 8.;
        let mut last = None;
        for (i, j) in self.jobs.iter().enumerate() {
            let g = group(j);
            if last != Some(g) {
                places.push((y, Err(g)));
                y += section_height;
                last = Some(g);
            }
            places.push((y, Ok(i)));
            y += row_height;
        }
        self.queue_height = y + 8.;
        self.offset.1 = (self.queue_height - r.h).max(0.);
        if std::mem::take(&mut self.follow)
            && let Some((y, _)) = places
                .iter()
                .find(|(_, p)| p.is_ok_and(|i| Some(self.jobs[i].id) == self.cursor))
        {
            // The first row brings its section's title along.
            let top = if *y < 8. + section_height + 1. {
                0.
            } else {
                *y - 8.
            };
            self.offset.0 = self
                .offset
                .0
                .clamp((y + row_height + 8. - r.h).min(top), top);
        }
        self.offset.0 = self.offset.0.clamp(0., self.offset.1);
        let mut list = Canvas::new();
        let mut bars = progress.as_ref().map(|_| Canvas::new());
        let first_hit = self.hits.len();
        for (y, place) in places {
            let y = r.y + y - self.offset.0;
            if y > r.y + r.h || y + row_height < r.y {
                continue;
            }
            match place {
                Err(g) => {
                    let count = self.jobs.iter().filter(|j| group(j) == g).count();
                    let inputs = section_header::Inputs {
                        title: GROUPS[g],
                        count: &count.to_string(),
                    };
                    let size = [Some(r.w - 16.), Some(section_height)];
                    put(&mut list, [r.x + 8., y], &[], |c| {
                        section_header::draw_with_layout(c, size, &inputs, [MEDIUM], text)
                    });
                    // Clearing hides nothing here.
                    if g == FINISHED && !self.history {
                        // In line with the rows' own text, with room around it to click.
                        let hit = Rect::new(r.x + r.w - 60., y, 52., section_height);
                        let hover = self.target(hit, Hit::Clear);
                        let line =
                            Rect::new(hit.x, y + (section_height - 14.) / 2., hit.w - 12., 14.);
                        let color = if hover { PRIMARY } else { SECONDARY };
                        let t = label(line, "Clear", color, 11., MEDIUM);
                        list.text(t.align(Align::End, Align::Start));
                    }
                }
                Ok(i) => {
                    let j = self.jobs[i].clone();
                    self.row(
                        &mut list,
                        bars.as_mut(),
                        &j,
                        Rect::new(r.x + 8., y, r.w - 16., row_height),
                        text,
                    );
                }
            }
        }
        // Rows scrolled out of the pane can neither be seen nor clicked.
        for (hit, _) in &mut self.hits[first_hit..] {
            *hit = hit.intersect(r);
        }
        if self.offset.1 > 0. {
            let len = (r.h * r.h / self.queue_height).max(24.);
            let y = r.y + (r.h - len) * self.offset.0 / self.offset.1;
            let bar = Rect::new(r.x + r.w - 5., y + 2., 3., len - 4.);
            list.shape(Shape::rect(bar).radius(1.5).fill(hex(CONTROL)));
        }
        if let (Some(mut bars), Some(progress)) = (bars, progress) {
            bars.intersect_clip(Clip::rounded_rect(r, [0.; 4]));
            progress.append_at(bars, [0., 0.]);
        }
        list.intersect_clip(Clip::rounded_rect(r, [0.; 4]));
        c.append_at(list, [0., 0.]);
    }
    fn row(
        &mut self,
        c: &mut Canvas,
        progress: Option<&mut Canvas>,
        j: &Snapshot,
        r: Rect,
        text: &mut dyn Backend,
    ) {
        // While a link is being added nothing in the queue is shown beside it.
        let selected = self.adding.is_none() && self.cursor == Some(j.id);
        if selected {
            row_highlight(c, r, false);
        } else if self.contains(r) {
            c.shape(Shape::rect(r).radius(10.).fill(hex(RAISED)));
        } else if j.state == Failed {
            row_highlight(c, r, true);
        }
        let art = Rect::new(r.x + 6., r.y + (r.h - 48.) / 2., 85., 48.);
        thumbnail(c, art, self.covers.get(&j.id), j.state == Running);
        if matches!(j.state, Running | Done) {
            play(c, art, 24.);
        }
        let x = art.x + art.w + 12.;
        let mut end = r.x + r.w - 6.;
        if j.state == Failed
            && let Some((name, hit)) = primary(j)
        {
            let b = self.button(
                c,
                [end, r.y + (r.h - 24.) / 2.],
                true,
                Kind::Line,
                name,
                hit,
                text,
            );
            end = b.x - 12.;
        }
        let size = [Some(end - x), None];
        let title = name(j);
        let place = |h: f32| [x, r.y + ((r.h - h) / 2.).round()];
        if moving(j) {
            let mut status = time_left(j);
            if !self.preview
                && j.state == Running
                && let Some(n) = j.progress.and_then(|p| p.bytes_per_second)
            {
                status = format!("{}   {status}", speed(n));
            }
            let inputs = row_progress::Inputs {
                title: &title,
                status: &status,
            };
            transfer_progress(
                progress.unwrap_or(c),
                place(36.),
                row_progress::node::PROGRESS,
                j,
                selected || self.contains(r),
                |c| row_progress::draw_with_layout(c, size, &inputs, [MEDIUM, REGULAR], text),
            );
        } else if j.state == Failed {
            let (detail, ..) = trouble(j);
            let inputs = row_failed::Inputs {
                title: &title,
                detail: &detail,
            };
            put(c, place(36.), &[], |c| {
                row_failed::draw_with_layout(c, size, &inputs, [MEDIUM, REGULAR], text)
            });
        } else if j.state == Done {
            let [x, y] = place(36.);
            let mut available = end - x;
            let mut icon = Canvas::new();
            check::draw_selection(&mut icon);
            c.append_at(icon, [x, y + 1.]);
            if (selected || !self.preview)
                && let Some(time) = j.finished
            {
                let line = Rect::new(end - 80., y + 1., 80., 16.);
                let date = label(line, &clock::day(time, self.now), TERTIARY, 12., REGULAR);
                let width = date
                    .measure(text, None)
                    .map_or(line.w, |m| m[0].ceil().min(line.w));
                c.text(date.align(Align::End, Align::Start));
                available -= width + 16.;
            }
            let inset = 17.;
            let line = Rect::new(x + inset, y, available - inset, 18.);
            c.text(label(line, &title, PRIMARY, 14., MEDIUM));
            let format = format(j).and_then(|f| f.split(' ').next().map(str::to_owned));
            let size = self.sizes.get(&j.id).copied().map(bytes);
            let detail = join(&[size, format, Some(host(j))]);
            c.text(label(
                Rect::new(x, y + 20., end - x, 16.),
                &detail,
                SECONDARY,
                12.,
                REGULAR,
            ));
        } else {
            let status = match j.state {
                Queued => "Waiting",
                Paused if j.held => match self.adding.as_ref().map(|a| &a.draft) {
                    Some(Some(_)) => "Choosing",
                    _ => "Reading",
                },
                Paused => "Paused",
                Cancelled => "Cancelled",
                Archived => "Already saved",
                _ => "Finished",
            };
            let detail = host(j);
            let inputs = row_text::Inputs {
                title: &title,
                status,
                detail: &detail,
            };
            put(c, place(36.), &[], |c| {
                row_text::draw_with_layout(c, size, &inputs, [MEDIUM, REGULAR], text)
            });
        }
        // After the row's button, which is found first.
        self.hits.push((r, Hit::Select(j.id)));
    }
    pub fn follow_preview(&mut self, now: std::time::Instant) {
        let visible = self
            .selected()
            .filter(|j| self.preview && self.adding.is_none() && j.state == Done)
            .map(|j| j.id);
        if self.autoplay.due(visible, now)
            && self.player.is_none()
            && let Some(job) = self.selected()
        {
            self.player = Some(Player::start(job.id, job.destination.clone(), true));
        }
    }

    pub fn refresh_player(&mut self) -> bool {
        let Some(player) = &mut self.player else {
            return false;
        };
        player.finish_click(Instant::now());
        match player.refresh() {
            Ok(changed) => changed,
            Err(e) => {
                // A failed automatic preview quietly keeps the artwork. A click
                // retries explicitly and can explain a missing file or decoder.
                if !player.probing() {
                    self.message = e.to_string();
                }
                self.player = None;
                true
            }
        }
    }

    fn seek_fraction(&self) -> f64 {
        ((self.mouse.0 - self.seek.0) / self.seek.1).clamp(0., 1.) as f64
    }

    pub fn set_fullscreen(&mut self, fullscreen: bool) {
        self.fullscreen = fullscreen;
        self.scrubbing = false;
        self.mouse = (-1., -1.);
        if let Some(p) = &mut self.player {
            p.cancel_click();
        }
    }

    pub fn video_click(&mut self, id: u64, deadline: Instant) {
        // Starting a stopped preview is safe on the first click. Only a
        // play/pause toggle has to wait for a possible second press.
        let toggle = self.player.as_ref().is_some_and(|p| !p.probing());
        if !toggle {
            self.transport(Hit::Playback(id));
        }
        if let Some(p) = self.player.as_mut().filter(|p| p.id == id) {
            p.click(self.mouse, deadline, toggle);
        }
    }

    pub fn video_double_click(&mut self, now: Instant) -> bool {
        let Some(Hit::Playback(id)) = self.hit() else {
            return false;
        };
        self.player
            .as_mut()
            .is_some_and(|p| p.id == id && p.double_click(self.mouse, now))
    }

    pub fn transport(&mut self, hit: Hit) {
        let Some(job) = self
            .selected()
            .filter(|j| j.state == Done && self.preview && self.adding.is_none())
        else {
            return;
        };
        let id = job.id;
        if hit == Hit::Playback(id) && self.player.is_none() {
            self.player = Some(Player::start(id, job.destination.clone(), false));
            self.autoplay.cancel(id);
            return;
        }
        let seek = (self.seek.1 > 0.).then(|| self.seek_fraction());
        match (hit, &mut self.player) {
            (Hit::Playback(clicked), Some(p)) if clicked == id && p.probing() => {
                p.send(Control::Resume);
            }
            (Hit::Playback(clicked), Some(p)) if clicked == id => p.send(Control::Toggle),
            (Hit::Mute(clicked), Some(p)) if clicked == id => p.send(Control::Mute),
            (Hit::Seek(clicked), Some(p))
                if clicked == id
                    && let Some(seek) = seek =>
            {
                p.send(Control::Seek(seek * p.state.duration));
            }
            _ => {}
        }
    }

    fn video_targets(&mut self, c: &mut Canvas, art: Rect, id: u64, state: Option<&Playback>) {
        let Some(state) = state.filter(|s| s.ready) else {
            self.target(art, Hit::Playback(id));
            return;
        };
        if self.scrubbing
            || (self.contains(art)
                && (!self.fullscreen || self.mouse.1 >= art.h - FULLSCREEN_CONTROLS_ZONE))
        {
            let y = art.y + art.h - 38.;
            c.shape(Shape::rect(Rect::new(art.x, y, art.w, 38.)).fill(hexa(0x101114ea)));
            let sound = Rect::new(art.x + art.w - 70., y + 5., 60., 28.);
            let hover = self.target(sound, Hit::Mute(id));
            let color = if hover { ACCENT_HOVER } else { PRIMARY };
            let word = if state.muted { "Unmute" } else { "Mute" };
            c.text(
                label(
                    Rect {
                        y: y + 11.,
                        h: 16.,
                        ..sound
                    },
                    word,
                    color,
                    12.,
                    MEDIUM,
                )
                .align(Align::Center, Align::Start),
            );
            let track = Rect::new(art.x + 72., y + 17., art.w - 206., 4.);
            self.seek = (track.x, track.w);
            let duration = state.duration;
            let position = if self.scrubbing {
                self.seek_fraction() * duration
            } else if state.ended {
                duration
            } else {
                state.position
            };
            for (x, seconds) in [
                (track.x - 63., position),
                (track.x + track.w + 3., duration),
            ] {
                c.text(
                    label(
                        Rect::new(x, y + 11., 60., 16.),
                        &clock::length(seconds.floor()),
                        PRIMARY,
                        12.,
                        MEDIUM,
                    )
                    .align(Align::Center, Align::Start),
                );
            }
            let fraction = if duration > 0. {
                self.target(
                    Rect::new(track.x - 4., y + 5., track.w + 8., 28.),
                    Hit::Seek(id),
                );
                (position / duration).clamp(0., 1.) as f32
            } else {
                0.
            };
            c.shape(Shape::rect(track).radius(2.).fill(hex(TRACK)));
            if fraction > 0. {
                let fill = Rect {
                    w: track.w * fraction,
                    ..track
                };
                c.shape(Shape::rect(fill).radius(2.).fill(hex(ACCENT)));
            }
            if duration > 0. {
                c.shape(
                    Shape::rect(Rect::new(
                        track.x + fraction * track.w - 5.,
                        y + 14.,
                        10.,
                        10.,
                    ))
                    .radius(5.)
                    .fill(hex(PRIMARY)),
                );
            }
        }
        // More specific hit targets above take precedence.
        self.target(art, Hit::Playback(id));
    }

    fn poster(&self, id: u64) -> Option<&Image> {
        self.picture
            .as_ref()
            .filter(|(key, _)| *key == id)
            .map(|(_, img)| img)
            .or_else(|| self.covers.get(&id))
    }

    /// Reserve space below the picture for the caption, actions and inspector.
    /// The poster and decoded frames use the same bounds, including on hover.
    fn art_bounds(r: Rect, image: Option<[u32; 2]>, playable: bool) -> Rect {
        let h = if playable {
            match image {
                Some([w, h]) if w > h => (r.w * h as f32 / w as f32)
                    .ceil()
                    .min(r.h - COMPACT_FILE_DETAILS),
                _ => (r.h - FILE_DETAILS).min(r.w * 9. / 16.),
            }
            .max(116.)
        } else {
            (r.h * 0.46).min(r.h - 232.).max(0.).min(r.w * 9. / 16.)
        }
        .round();
        Rect { h, ..r }
    }
    fn artwork(&self, c: &mut Canvas, r: Rect, image: Option<&Image>, playable: bool) -> Rect {
        let art = Self::art_bounds(r, image.map(|img| img.size), playable);
        match image {
            // Static landscape covers fill the artwork slot. Video and portrait
            // posters always show the full frame.
            Some(img) if !playable && img.size[0] > img.size[1] => {
                c.shape(Shape::rect(art).paint(Paint::Image(ImagePaint::new(img.clone()))));
            }
            None if !playable => block(c, art, CONTROL),
            _ => draw_frame(c, art, image),
        }
        artwork_shadow(c, art);
        art
    }
    fn pane(&mut self, c: &mut Canvas, r: Rect, text: &mut dyn Backend, video: Option<Rect>) {
        if let Some(a) = self.adding.take() {
            self.adding = Some(self.add(c, r, a, text));
            return;
        }
        let Some(j) = self.selected().cloned() else {
            return;
        };
        let state = match j.state {
            Done => j.finished.map(|t| match clock::day(t, self.now) {
                day if day.contains(':') => format!("Finished at {day}"),
                day if day == "Yesterday" => "Finished yesterday".into(),
                day => format!("Finished {day}"),
            }),
            _ => None,
        };
        let length = j.duration.map(clock::length);
        let source = match state {
            Some(state) => join(&[Some(host(&j)), length, Some(state)]),
            None => join(&[Some(host(&j)), format(&j), length]),
        };
        let art = video.unwrap_or_else(|| {
            let art = self.artwork(c, r, self.poster(j.id), j.state == Done);
            if j.state == Done {
                let state = self.player.as_ref().map(|p| p.state.clone());
                self.video_targets(c, art, j.id, state.as_ref());
            }
            art
        });
        // Reserve padding, tabs and one complete log line below the facts.
        let compact = r.h - art.h < 272.;
        let mut body = below_artwork(r, art, if compact { 8. } else { 20. });
        let mut caption = body;
        if j.state == Done {
            let end = [body.x + body.w, body.y];
            let finder = self.button(
                c,
                end,
                true,
                Kind::Neutral,
                "Show in Finder",
                Hit::Reveal(j.id),
                text,
            );
            let at = [finder.x - 12., body.y];
            let open = self.button(c, at, true, Kind::Accent, "Open", Hit::Open(j.id), text);
            caption.w = open.x - body.x - 20.;
        }
        let gap = if compact {
            6.
        } else if moving(&j) {
            12.
        } else {
            16.
        };
        let mut y = preview_caption(c, caption, &name(&j), &source);
        y += if j.state == Done { 8. } else { gap };
        let mut live = None;
        match j.state {
            Running | Paused | Recording if moving(&j) => {
                let speed = match j.progress.and_then(|p| p.bytes_per_second) {
                    _ if j.state != Running => time_left(&j),
                    Some(n) => speed(n),
                    None => "Starting".into(),
                };
                let left = if j.state == Running && j.progress.is_some() {
                    time_left(&j)
                } else {
                    String::new()
                };
                let done = fraction(&j);
                let percent = done.map_or(String::new(), |f| format!("{:.0}%", f * 100.));
                let moved = transferred(&j);
                let inputs = transfer::Inputs {
                    s: &speed,
                    _2_min_left: &left,
                    _412_of_606_mb: &moved,
                    _68: &percent,
                };
                let fonts = [SEMIBOLD, REGULAR, MEDIUM];
                transfer_progress(c, [body.x, y], transfer::node::PROGRESS, &j, true, |c| {
                    transfer::draw_with_layout(c, [Some(body.w), None], &inputs, fonts, text)
                });
                y += 66. + gap;
                if !compact {
                    fact(c, [body.x, y, body.w], "Saving to", &saved_in(&j));
                    y += 16. + gap;
                }
                if j.state == Running && j.progress.is_some() {
                    let text = match j.progress.and_then(|p| p.bytes_per_second) {
                        Some(n) => format!("[download] {moved} at {}, {left}", self::speed(n)),
                        None => format!("[download] {moved}"),
                    };
                    live = Some(LogLine { at: self.now, text });
                }
            }
            Failed => {
                let (reason, advice, sign_in) = trouble(&j);
                let line = Rect::new(body.x, y, body.w, 18.);
                c.text(label(line, &reason, DANGER, 14., MEDIUM));
                let line = Rect::new(body.x, y + 22., body.w, 18.);
                c.text(label(line, &advice, SECONDARY, 12., REGULAR));
                y += 40. + gap;
                let with = |b| Hit::Control(j.id, Action::RetryWithBrowser(b));
                let buttons: Vec<(Kind, String, Hit)> = if sign_in && self.browsers {
                    let jar = Hit::Control(j.id, Action::RetryWithJar);
                    let others = Browser::ALL[1..].iter();
                    others
                        .map(|b| (Kind::Neutral, b.name().into(), with(*b)))
                        .chain([(Kind::Neutral, "Cookie Jar".into(), jar)])
                        .collect()
                } else if sign_in {
                    vec![
                        (
                            Kind::Accent,
                            "Retry with Safari sign-in".into(),
                            with(Browser::Safari),
                        ),
                        (
                            Kind::Neutral,
                            "Choose another browser".into(),
                            Hit::Browsers,
                        ),
                    ]
                } else {
                    let retry = Hit::Control(j.id, Action::Retry);
                    vec![(Kind::Accent, "Try again".into(), retry)]
                };
                let mut x = body.x + body.w;
                for (kind, name, hit) in buttons.into_iter().rev() {
                    x = self.button(c, [x, y], true, kind, &name, hit, text).x - 12.;
                }
                y += 26. + gap;
            }
            Done => {
                let size = self.sizes.get(&j.id).copied().map(bytes);
                let from = match j.uploaded.as_deref().and_then(clock::published) {
                    Some(date) => format!("{}, published {date}", host(&j)),
                    None => host(&j),
                };
                let facts = [
                    ("Size", size.unwrap_or_else(|| "Moved or deleted".into())),
                    ("Format", join(&[format(&j), Some("MKV".into())])),
                    ("Saved in", saved_in(&j)),
                    ("From", from),
                ];
                if compact {
                    // Full-width landscape playback can leave just 180 points.
                    let width = (body.w - 16.) / 2.;
                    for pair in facts.as_chunks::<2>().0 {
                        for (i, (key, value)) in pair.iter().enumerate() {
                            let x = body.x + i as f32 * (width + 16.);
                            fact(c, [x, y, width], key, value);
                        }
                        y += 19.;
                    }
                    y += 4.;
                } else {
                    for (key, value) in facts {
                        fact(c, [body.x, y, body.w], key, &value);
                        y += 24.;
                    }
                    y += 8.;
                }
            }
            _ => {
                let running = self.jobs.iter().filter(|j| j.state == Running).count();
                let note = match j.state {
                    Queued if running >= 2 => {
                        "Starts when one of the two running downloads finishes."
                    }
                    Queued => "Starts in a moment.",
                    Paused => "Paused before it started.",
                    Archived => "yt-dlp's archive says you already have this video.",
                    _ => {
                        "You cancelled this download. Trying again continues from where it stopped."
                    }
                };
                let line = Rect::new(body.x, y, body.w, 18.);
                c.text(label(line, note, SECONDARY, 12., REGULAR));
                y += 18. + gap;
                fact(c, [body.x, y, body.w], "Saving to", &saved_in(&j));
                y += 16. + gap;
            }
        }
        body.h -= y - body.y;
        body.y = y;
        let empty = match j.state {
            Queued => "The log starts with the download.",
            _ => "No log was kept for this download.",
        };
        if self.inspector.id == Some(j.id) {
            block(c, Rect::new(body.x, body.y, body.w, 1.), LINE);
            for (name, dx, width, is_log) in [("Metadata", 0., 62., false), ("Log", 78., 26., true)]
            {
                let r = Rect::new(body.x + dx, body.y + 8., width, 28.);
                let hover = self.target(r, Hit::Details(is_log));
                let active = self.inspector.log == is_log;
                let color = if active || hover { PRIMARY } else { TERTIARY };
                c.text(label(
                    Rect::new(r.x, r.y + 6., r.w, 16.),
                    name,
                    color,
                    12.,
                    MEDIUM,
                ));
                if active {
                    block(
                        c,
                        Rect::new(r.x, r.y + 26., if is_log { 21. } else { 54. }, 2.),
                        ACCENT,
                    );
                }
            }
            if !self.inspector.log {
                self.button(
                    c,
                    [body.x + body.w, body.y + 10.],
                    true,
                    Kind::Small,
                    "Copy JSON",
                    Hit::CopyMetadata,
                    text,
                );
                self.inspector.draw(
                    c,
                    Rect::new(body.x, body.y + 46., body.w, body.h - 46.),
                    text,
                );
                return;
            }
        }
        self.log(c, body, live, empty, text);
    }
    fn log(
        &mut self,
        c: &mut Canvas,
        r: Rect,
        live: Option<LogLine>,
        empty: &str,
        text: &mut dyn Backend,
    ) {
        let tabs = self.adding.is_none()
            && self.inspector.id.is_some()
            && self.inspector.id == self.cursor;
        if !tabs {
            block(c, Rect::new(r.x, r.y, r.w, 1.), LINE);
        }
        let at = [r.x, r.y + 10.];
        let mut lines: Vec<LogLine> = self.lines().to_vec();
        if lines.is_empty() && live.is_none() {
            let line = Rect::new(r.x, at[1] + 5., r.w, 14.);
            if !tabs {
                c.text(label(line, "Log", SECONDARY, 11., MEDIUM));
            }
            let line = Rect::new(r.x, at[1] + 35., r.w, 16.);
            c.text(label(line, empty, TERTIARY, 12., REGULAR));
            self.log_offset = (0., 0.);
            return;
        }
        let inputs = log_header::Inputs {
            title: if tabs { " " } else { "Log" },
            label: "Copy log",
        };
        let wide = [Some(r.w), None];
        let copy = Rect::new(r.x + r.w - 76., at[1], 76., 24.);
        let swap = if !self.lines().is_empty() && self.target(copy, Hit::Copy) {
            [(CONTROL, CONTROL_HOVER)]
        } else {
            [(CONTROL, CONTROL)]
        };
        put(c, at, &swap, |c| {
            log_header::draw_with_layout(c, wide, &inputs, [MEDIUM], text)
        });
        let area = Rect::new(r.x, r.y + 45., r.w, r.h - 45.);
        let current = live.is_some();
        lines.extend(live);
        lines.drain(..lines.len().saturating_sub(LINES));
        // Whole lines only, ending with the newest unless scrolled up.
        let mut height = 0.;
        let mut heights = vec![];
        for line in &lines {
            let inputs = log_line::Inputs {
                time: " ",
                message: &line.text,
            };
            let boxes = log_line::selection_layout(wide, &inputs, [REGULAR], text);
            let h = boxes.map_or(22., |b| b[0].h);
            heights.push(h);
            height += h;
        }
        self.log_offset.1 = (height - area.h).max(0.);
        self.log_offset.0 = self.log_offset.0.min(self.log_offset.1);
        let mut end = lines.len();
        let mut hidden = 0.;
        while end > 1 && hidden + heights[end - 1] / 2. < self.log_offset.0 {
            end -= 1;
            hidden += heights[end];
        }
        let mut first = end;
        let mut room = area.h;
        while first > 0 && heights[first - 1] <= room {
            first -= 1;
            room -= heights[first];
        }
        let mut y = area.y;
        for i in first..end {
            let line = &lines[i];
            let color = if line.is_error() {
                DANGER
            } else if current && i + 1 == lines.len() {
                PRIMARY
            } else {
                SECONDARY
            };
            let inputs = log_line::Inputs {
                time: " ",
                message: &line.text,
            };
            put(c, [area.x, y], &[(PRIMARY, color)], |c| {
                log_line::draw_with_layout(c, wide, &inputs, [REGULAR], text)
            });
            // Drawn here because the design's column is too narrow for 22:38:05.
            let time = Rect::new(area.x, y + 3., 58., 16.);
            c.text(label(
                time,
                &clock::seconds(line.at),
                TERTIARY,
                12.,
                REGULAR,
            ));
            y += heights[i];
        }
    }
    /// Keep the quality preference beside the heading to leave room for choices.
    fn always(&mut self, c: &mut Canvas, [x, y]: [f32; 2], on: bool) {
        let hover = self.target(Rect::new(x, y, 220., ALWAYS), Hit::Always);
        let mark = Shape::rect(Rect::new(x + 12., y + 8., 14., 14.)).radius(4.);
        if on {
            c.shape(mark.fill(hex(ACCENT)));
            for (from, to) in [([3.6, 7.3], [6., 9.8]), ([6., 9.8], [10.5, 4.4])] {
                let at = |p: [f32; 2]| [x + 12. + p[0], y + 8. + p[1]];
                c.shape(Shape::line(at(from), at(to), 1.7).fill(hex(ON_ACCENT)));
            }
        } else {
            let line = if hover { SECONDARY } else { TRACK };
            c.shape(mark.stroke(1.5, hex(line), StrokeAlign::Inside));
        }
        let color = if on || hover { PRIMARY } else { SECONDARY };
        let r = Rect::new(x + 38., y + 6., 220., 18.);
        c.text(label(r, "Always choose this quality", color, 12., REGULAR));
    }
    fn add(&mut self, c: &mut Canvas, r: Rect, mut a: Adding, text: &mut dyn Backend) -> Adding {
        let site = a.host.strip_prefix("www.").unwrap_or(&a.host).to_owned();
        let Some(draft) = a.draft.clone() else {
            let art = self.artwork(c, r, None, false);
            let mut body = below_artwork(r, art, 20.);
            let next = preview_caption(c, body, "Reading the link…", &site) + 16.;
            body.h -= next - body.y;
            body.y = next;
            let end = [body.x + body.w, body.y];
            self.button(
                c,
                end,
                true,
                Kind::Neutral,
                "Use defaults",
                Hit::Defaults,
                text,
            );
            body.y += 42.;
            body.h -= 42.;
            self.adding = Some(a);
            self.log(c, body, None, "Waiting for yt-dlp.", text);
            return self.adding.take().unwrap();
        };
        let site = join(&[Some(site), draft.duration.map(clock::length)]);
        let art = self.artwork(c, r, draft.picture.as_ref(), false);
        let body = below_artwork(r, art, 12.);
        let format_y = preview_caption(c, body, &draft.title, &site) + 8.;
        let line = Rect::new(body.x, format_y, body.w - 220., 14.);
        c.text(label(line, "Format", SECONDARY, 11., MEDIUM));
        self.always(c, [body.x + body.w - 220., format_y - 8.], a.always);
        let top = format_y + 22.;
        let count = draft.options.len();
        let room = ((body.y + body.h - 34. - top) / CHOICE) as usize;
        let rows = room.clamp(1, count);
        a.choice = a.choice.min(count - 1);
        a.first = a.first.min(count - rows);
        if a.choice >= a.first + rows && self.format_scroll == 0. {
            a.first = a.choice + 1 - rows;
        }
        let size = [Some(body.w), None];
        for (row, i) in (a.first..a.first + rows).enumerate() {
            let option = &draft.options[i];
            let r = Rect::new(body.x, top + row as f32 * CHOICE, body.w, CHOICE);
            let hover = self.target(r, Hit::Choose(i));
            let bytes = option.bytes.map(bytes).unwrap_or_default();
            if i == a.choice {
                let inputs = choice_on::Inputs {
                    name: &option.label,
                    size: &bytes,
                };
                put(c, [r.x, r.y], &[], |c| {
                    choice_on::draw_with_layout(c, size, &inputs, [REGULAR], text)
                });
            } else {
                if hover {
                    c.shape(Shape::rect(r).radius(7.).fill(hex(RAISED)));
                }
                let inputs = choice_off::Inputs {
                    name: &option.label,
                    size: &bytes,
                };
                put(c, [r.x, r.y], &[], |c| {
                    choice_off::draw_with_layout(c, size, &inputs, [REGULAR], text)
                });
            }
        }
        if count > rows {
            let track = rows as f32 * CHOICE;
            let len = track * rows as f32 / count as f32;
            let y = top + (track - len) * a.first as f32 / (count - rows) as f32;
            let bar = Rect::new(r.x + r.w - 9., y, 3., len);
            c.shape(Shape::rect(bar).radius(1.5).fill(hex(CONTROL)));
        }
        // The whole path does not fit beside the buttons in a narrow window.
        let folder = match self.folder.file_name().filter(|_| body.w < 480.) {
            Some(name) => name.to_string_lossy().into_owned(),
            None => folder(&self.folder),
        };
        let inputs = save_row::Inputs {
            save_to: "Save to",
            value: &folder,
            label: "Download",
            label_2: "Use defaults",
        };
        let y = top + rows as f32 * CHOICE + 8.;
        let fonts = [REGULAR, MEDIUM];
        let boxes = save_row::selection_layout(size, &inputs, fonts, text)
            .expect("the design's own layout solves")
            .map(|r| r.translate([body.x, y]));
        use save_row::node::{BUTTON, BUTTON_2, FIELD};
        self.target(boxes[FIELD], Hit::Folder);
        let mut swap = vec![];
        if self.target(boxes[BUTTON], Hit::Download) {
            swap.push((ACCENT, ACCENT_HOVER));
        }
        if self.target(boxes[BUTTON_2], Hit::Defaults) {
            swap.push((CONTROL, CONTROL_HOVER));
        }
        put(c, [body.x, y], &swap, |c| {
            save_row::draw_with_layout(c, size, &inputs, fonts, text)
        });
        a
    }
}
/// Hit height of the checkbox beside the format heading.
const ALWAYS: f32 = 30.;
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Accent,
    Neutral,
    Small,
    Line,
}
fn artwork_shadow(c: &mut Canvas, art: Rect) {
    c.shape(Shape::rect(art).shadow(Shadow::inner(hexa(0x000000a8), [1., 1.], 9.8)));
}
fn draw_frame(c: &mut Canvas, art: Rect, image: Option<&Image>) {
    block(c, art, 0x000000);
    if let Some(img) = image {
        let img = ImagePaint::new(img.clone()).scale_mode(ImageScaleMode::Fit);
        c.shape(Shape::rect(art).paint(Paint::Image(img)));
    }
}
/// The heading and source stay outside the transport hit area.
fn preview_caption(c: &mut Canvas, r: Rect, heading: &str, source: &str) -> f32 {
    let inputs = preview_details::Inputs { heading, source };
    let boxes = put(c, [r.x, r.y], &[], |c| {
        preview_details::draw_with_layout(c, Some([r.w, 46.]), &inputs, [SEMIBOLD, REGULAR])
    });
    r.y + boxes[preview_details::node::ROOT].h
}

fn below_artwork(pane: Rect, art: Rect, padding: f32) -> Rect {
    Rect::new(
        pane.x + 20.,
        art.y + art.h + padding,
        pane.w - 40.,
        pane.h - art.h - 2. * padding,
    )
}
/// A name and its value on one 16-point line.
fn fact(c: &mut Canvas, [x, y, w]: [f32; 3], key: &str, value: &str) {
    let r = Rect::new(x, y, 72., 16.);
    c.text(label(r, key, TERTIARY, 12., REGULAR));
    let r = Rect::new(x + 80., y, w - 80., 16.);
    c.text(label(r, value, PRIMARY, 12., REGULAR));
}
/// The design's play circle, centred on a picture.
fn play(c: &mut Canvas, on: Rect, size: f32) -> Rect {
    let r = Rect::new(
        on.x + ((on.w - size) / 2.).round(),
        on.y + ((on.h - size) / 2.).round(),
        size,
        size,
    );
    // The design draws it 24 points wide, with the mark at (9.6, 7.1).
    let scale = size / 24.;
    for (draw, at) in [
        (play_circle::draw_selection as fn(&mut Canvas), [0., 0.]),
        (play_mark::draw_selection, [9.6, 7.1]),
    ] {
        let mut piece = Canvas::new();
        draw(&mut piece);
        for item in piece.items() {
            if let Item::Shape(shape) = item {
                c.shape(shape.clone().transform(Transform::new([
                    [scale, 0., r.x + at[0] * scale],
                    [0., scale, r.y + at[1] * scale],
                ])));
            }
        }
    }
    r
}
