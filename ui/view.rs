//! The queue panel. Colours, type and row geometry come from the Figma design
//! (node 15:8), exported with figleaf's plugin CLI and adapted to live data.
use figleaf::{
    Canvas, Rect, Shape, StrokeAlign, StrokeCap, Text, Transform, VectorPath, WindingRule, hex,
    hexa, paint::Align, text::TextTruncation,
};
use yt_download::{Action, Snapshot, State::*};
const BG: u32 = 0x000000;
const LINE: u32 = 0x393a42;
const KEY: u32 = 0x41424b;
const KEY_HOVER: u32 = 0x5a5b67;
const HOVER: u32 = 0x17171b;
const DIM: u32 = 0xafb1bd;
const TITLE: u32 = 0xf0f2f2;
const WHITE: u32 = 0xf6f6fb;
const ORANGE: u32 = 0xff6900;
const TEAL: u32 = 0x00c8b3;
const RED: u32 = 0xff8c84;
const REGULAR: usize = 0;
const SEMIBOLD: usize = 1;
const MEDIUM: usize = 2;
/// Height of the header, which doubles as the window's title bar.
pub const HEADER: f32 = 52.;
const FOOTER: f32 = 45.;
const ROW: f32 = 62.;
const LIST: f32 = HEADER + 1.;
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    Paste,
    Setup,
    Select(u64),
    Inspect(u64),
    Close,
    Choose(usize),
    Filter(usize),
    Control(u64, Action),
    Reveal(u64),
    Run,
}
#[derive(Default)]
pub struct View {
    pub draft: Option<crate::Draft>,
    /// The job shown in the details view.
    pub selected: Option<u64>,
    /// The highlighted row, which the keyboard commands act on.
    pub cursor: Option<u64>,
    /// The highlighted format while a draft is open.
    pub choice: usize,
    pub covers: std::collections::HashMap<u64, figleaf::Image>,
    pub jobs: Vec<Snapshot>,
    pub filter: usize,
    pub offset: usize,
    pub message: String,
    pub mouse: (f32, f32),
    hits: Vec<(Rect, Hit)>,
    rows: usize,
}
fn block(c: &mut Canvas, r: Rect, color: u32, radius: f32) {
    c.shape(Shape::rect(r).radius(radius).fill(hex(color)));
}
fn label(c: &mut Canvas, r: Rect, s: &str, color: u32, size: f32, font: usize, align: Align) {
    c.text(
        Text::new(s, r)
            .font(font)
            .size(size, size + 5.)
            .align(align, Align::Center)
            .wrap()
            .max_lines(1)
            .text_truncation(TextTruncation::Ending)
            .clip(r)
            .color(hex(color)),
    );
}
/// Approximate advance of 12-point interface text, for placing short labels.
fn advance(s: &str) -> f32 {
    s.chars().count() as f32 * 6.6 + 4.
}
fn bytes(n: u64) -> String {
    let mut v = n as f64;
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if v < 1000. {
            return format!("{v:.1} {unit}");
        }
        v /= 1000.;
    }
    format!("{v:.1} PB")
}
fn group(j: &Snapshot) -> usize {
    match j.state {
        Running | Queued | Recording => 1,
        Done => 3,
        _ => 2,
    }
}
fn name(j: &Snapshot) -> String {
    j.title.clone().unwrap_or_else(|| {
        j.destination
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into()
    })
}
fn fraction(j: &Snapshot) -> Option<f32> {
    let p = j.progress?;
    let total = p.total.filter(|n| *n > 0)?;
    Some((p.bytes as f32 / total as f32).min(1.))
}
fn status(j: &Snapshot) -> (&'static str, u32) {
    match j.state {
        Running => ("Downloading", TITLE),
        Queued => ("Queued", DIM),
        Paused => ("Paused", DIM),
        Failed => ("Failed", RED),
        Cancelled => ("Cancelled", DIM),
        Archived => ("In archive", DIM),
        Done => ("Finished", TEAL),
        Recording => ("Recording", DIM),
    }
}
/// What Return does to a job.
fn primary(j: &Snapshot) -> Option<(&'static str, Hit)> {
    let id = j.id;
    Some(match j.state {
        Running | Queued => ("Pause", Hit::Control(id, Action::Pause)),
        Paused => ("Resume", Hit::Control(id, Action::Resume)),
        Failed | Cancelled => ("Retry", Hit::Control(id, Action::Retry)),
        Archived => ("Get again", Hit::Control(id, Action::Again)),
        Done => ("Reveal", Hit::Reveal(id)),
        Recording => return None,
    })
}
fn cancel(j: &Snapshot) -> Option<Hit> {
    matches!(j.state, Queued | Paused | Running).then_some(Hit::Control(j.id, Action::Cancel))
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
    fn items(&self) -> Vec<usize> {
        (0..self.jobs.len())
            .filter(|i| self.filter == 0 || group(&self.jobs[*i]) == self.filter)
            .collect()
    }
    fn job(&self, id: Option<u64>) -> Option<&Snapshot> {
        self.jobs.iter().find(|j| Some(j.id) == id)
    }
    /// The job the keyboard commands act on: the one inspected, or the highlighted row.
    pub fn target(&self) -> Option<&Snapshot> {
        self.job(self.selected).or_else(|| {
            self.job(self.cursor)
                .filter(|j| self.filter == 0 || group(j) == self.filter)
        })
    }
    pub fn enter(&self) -> Option<Hit> {
        if self.draft.is_some() {
            return Some(Hit::Choose(self.choice));
        }
        primary(self.target()?).map(|(_, h)| h)
    }
    pub fn space(&self) -> Option<Hit> {
        if self.draft.is_some() {
            return None;
        }
        if self.selected.is_some() {
            return Some(Hit::Close);
        }
        self.target().map(|j| Hit::Inspect(j.id))
    }
    pub fn delete(&self) -> Option<Hit> {
        if self.draft.is_some() {
            return None;
        }
        cancel(self.target()?)
    }
    pub fn scroll(&mut self, delta: isize) {
        if let Some(d) = &self.draft {
            let last = d.options.len().saturating_sub(1);
            self.choice = self.choice.saturating_add_signed(delta).min(last);
        } else if self.selected.is_none() {
            let max = self.items().len().saturating_sub(self.rows);
            self.offset = self.offset.saturating_add_signed(delta).min(max);
        }
    }
    /// Move the highlight, bringing it into view.
    pub fn step(&mut self, delta: isize) {
        if self.draft.is_some() {
            return self.scroll(delta);
        }
        let items = self.items();
        let Some(last) = items.len().checked_sub(1) else {
            return;
        };
        let at = items
            .iter()
            .position(|i| Some(self.jobs[*i].id) == self.cursor)
            .map_or(0, |i| i.saturating_add_signed(delta).min(last));
        self.cursor = Some(self.jobs[items[at]].id);
        if self.selected.is_some() {
            self.selected = self.cursor;
        }
        self.offset = self
            .offset
            .clamp((at + 1).saturating_sub(self.rows.max(1)), at);
    }
    /// A key cap and its command.
    fn command(&mut self, c: &mut Canvas, x: f32, y: f32, key: &str, text: &str, hit: Option<Hit>) {
        let cap = cap_width(key);
        let all = Rect::new(x, y - 6., command_width(key, text) - 6., 33.);
        let hover = hit.is_some() && self.contains(all);
        let r = Rect::new(x, y, cap, 21.);
        block(c, r, if hover { KEY_HOVER } else { KEY }, 5.);
        if key == "↵" {
            return_arrow(c, r.x + 5.5, r.y + 6.5);
        } else {
            label(c, r, key, WHITE, 11., MEDIUM, Align::Center);
        }
        label(
            c,
            Rect::new(x + cap + 6., y, advance(text) + 6., 21.),
            text,
            if hover { WHITE } else { DIM },
            12.,
            MEDIUM,
            Align::Start,
        );
        if let Some(h) = hit {
            self.hits.push((all, h));
        }
    }
    fn button(&mut self, c: &mut Canvas, r: Rect, title: &str, hit: Hit) {
        let hover = self.contains(r);
        block(c, r, if hover { KEY_HOVER } else { KEY }, 5.);
        label(c, r, title, WHITE, 12., MEDIUM, Align::Center);
        self.hits.push((r, hit));
    }
    pub fn draw(&mut self, w: f32, h: f32) -> Canvas {
        self.hits.clear();
        if self.job(self.selected).is_none() {
            self.selected = None;
        }
        let mut c = Canvas::new();
        block(&mut c, Rect::new(0., 0., w, h), BG, 0.);
        self.header(&mut c, w);
        let notice = if self.message.is_empty() { 0. } else { 30. };
        let bottom = h - FOOTER - notice;
        if self.draft.is_some() {
            self.formats(&mut c, w, bottom);
        } else if self.selected.is_some() {
            self.details(&mut c, w);
        } else {
            self.list(&mut c, w, bottom);
        }
        // Whatever ran past the list ends at the footer.
        block(&mut c, Rect::new(0., bottom, w, h - bottom), BG, 0.);
        if notice > 0. {
            block(&mut c, Rect::new(8., bottom, w - 16., 1.), LINE, 0.);
            label(
                &mut c,
                Rect::new(20., bottom + 1., w - 40., notice - 1.),
                &self.message,
                TITLE,
                12.,
                MEDIUM,
                Align::Start,
            );
        }
        self.footer(&mut c, w, h);
        c
    }
    fn header(&mut self, c: &mut Canvas, w: f32) {
        // The window's close, minimise and zoom buttons sit left of the mark.
        let x = 84.;
        mark(c, x + 2.5, 20.);
        label(
            c,
            Rect::new(x + 30., 0., 96., HEADER),
            "yt-download",
            WHITE,
            15.,
            SEMIBOLD,
            Align::Start,
        );
        let speed = self
            .jobs
            .iter()
            .filter(|j| j.state == Running)
            .filter_map(|j| j.progress?.bytes_per_second)
            .sum::<f64>();
        let count = self.jobs.len();
        let summary = if self.draft.is_some() {
            "Choose a format".into()
        } else if speed > 0. {
            format!("{}/s", bytes(speed as u64))
        } else {
            format!("{count} download{}", if count == 1 { "" } else { "s" })
        };
        label(
            c,
            Rect::new(w - 140., 0., 120., HEADER),
            &summary,
            DIM,
            12.,
            REGULAR,
            Align::End,
        );
        if self.draft.is_none() && self.selected.is_none() {
            let mut x = 222.;
            for (i, title) in ["All", "Active", "On hold", "Finished"].iter().enumerate() {
                let count = self.jobs.iter().filter(|j| i == 0 || group(j) == i).count();
                let text = format!("{title} {count}");
                let r = Rect::new(x, 15., advance(&text) + 12., 22.);
                x += r.w + 2.;
                if i == self.filter {
                    block(c, r, KEY, 5.);
                }
                let lit = i == self.filter || self.contains(r);
                let color = if lit { WHITE } else { DIM };
                label(c, r, &text, color, 12., MEDIUM, Align::Center);
                self.hits.push((r, Hit::Filter(i)));
            }
        }
        block(c, Rect::new(8., HEADER, w - 16., 1.), LINE, 0.);
    }
    fn footer(&mut self, c: &mut Canvas, w: f32, h: f32) {
        block(c, Rect::new(8., h - FOOTER, w - 16., 1.), LINE, 0.);
        let y = h - FOOTER + 12.5;
        let mut left: Vec<(&str, &str, Option<Hit>)> = vec![];
        let mut right: Vec<(&str, &str, Option<Hit>)> = vec![];
        if self.draft.is_some() {
            left.push(("↑↓", "Select", None));
            left.push(("esc", "Cancel", Some(Hit::Close)));
            right.push(("↵", "Save as MKV", self.enter()));
        } else {
            if let Some(j) = self.target() {
                left.push(("↑↓", "Select", None));
                let space = if self.selected.is_some() {
                    "Back"
                } else {
                    "Details"
                };
                left.push(("space", space, self.space()));
                if let Some(hit) = cancel(j) {
                    left.push(("⌫", "Cancel", Some(hit)));
                }
            }
            if self.selected.is_none() {
                if self
                    .jobs
                    .iter()
                    .any(|j| matches!(j.state, Queued | Running | Recording))
                {
                    right.push(("⌘R", "Run", Some(Hit::Run)));
                }
                right.push(("⌘B", "Browser", Some(Hit::Setup)));
                right.push(("⌘V", "Paste URL", Some(Hit::Paste)));
            }
            if let Some((text, hit)) = self.target().and_then(primary) {
                right.push(("↵", text, Some(hit)));
            }
        }
        let mut x = 20.;
        for (key, text, hit) in left {
            self.command(c, x, y, key, text, hit);
            x += command_width(key, text);
        }
        let mut x = w - 20. + 6.;
        for (key, text, hit) in right.into_iter().rev() {
            x -= command_width(key, text);
            self.command(c, x, y, key, text, hit);
        }
    }
    fn list(&mut self, c: &mut Canvas, w: f32, bottom: f32) {
        let items = self.items();
        self.rows = ((bottom - LIST) / ROW) as usize;
        self.scroll(0);
        if items.is_empty() {
            self.cursor = None;
            let empty = self.jobs.is_empty();
            let mid = (LIST + bottom) / 2.;
            mark(c, w / 2. - 7.5, mid - 44.);
            let (title, hint) = if empty {
                (
                    "Your queue is empty",
                    "Copy a video link, then press ⌘V to choose where to save it.",
                )
            } else {
                (
                    "No matching downloads",
                    "Select All to see the entire queue.",
                )
            };
            let r = Rect::new(20., mid - 16., w - 40., 24.);
            label(c, r, title, WHITE, 15., SEMIBOLD, Align::Center);
            let r = Rect::new(20., mid + 10., w - 40., 20.);
            label(c, r, hint, DIM, 12., REGULAR, Align::Center);
            return;
        }
        if !items.iter().any(|i| Some(self.jobs[*i].id) == self.cursor) {
            self.cursor = Some(self.jobs[items[self.offset]].id);
        }
        for (row, index) in items.iter().skip(self.offset).take(self.rows).enumerate() {
            let j = self.jobs[*index].clone();
            self.row(c, &j, Rect::new(8., LIST + row as f32 * ROW, w - 16., ROW));
        }
        if items.len() > self.rows {
            let track = self.rows as f32 * ROW;
            let len = track * self.rows as f32 / items.len() as f32;
            let y =
                LIST + (track - len) * self.offset as f32 / (items.len() - self.rows).max(1) as f32;
            block(c, Rect::new(w - 6., y, 3., len), KEY, 1.5);
        }
    }
    fn row(&mut self, c: &mut Canvas, j: &Snapshot, r: Rect) {
        let hover = self.contains(r);
        if hover {
            block(c, r, HOVER, 10.);
        }
        if self.cursor == Some(j.id) {
            c.shape(
                Shape::rect(r)
                    .radius(10.)
                    .stroke(2., hex(0xffffff), StrokeAlign::Inside),
            );
        }
        let art = Rect::new(r.x + 12., r.y + 7., 93., 48.);
        cover(c, art, self.covers.get(&j.id), 5.);
        play(c, art.x + 36., art.y + 9.);

        let x = art.x + art.w + 11.;
        let end = r.x + r.w - 14.;
        let y = r.y + 14.5;
        let side;
        if hover {
            // Pointer controls stand in for the status while the row is hovered.
            let mut x = end;
            if let Some(hit) = cancel(j) {
                x -= 22.;
                self.button(c, Rect::new(x, y - 2., 22., 22.), "×", hit);
                x -= 6.;
            }
            if let Some((text, hit)) = primary(j) {
                let width = advance(text) + 16.;
                x -= width;
                self.button(c, Rect::new(x, y - 2., width, 22.), text, hit);
            }
            side = end - x;
        } else {
            let (text, color) = status(j);
            let mut text = text.to_string();
            let done = fraction(j).map(|f| format!("{:.0}%", f * 100.));
            if j.state == Running {
                let p = j.progress;
                let parts: Vec<_> = [
                    done,
                    p.and_then(|p| p.bytes_per_second)
                        .map(|n| format!("{}/s", bytes(n as u64))),
                    p.and_then(|p| p.eta_seconds)
                        .map(|t| format!("{}:{:02} left", t / 60, t % 60)),
                ]
                .into_iter()
                .flatten()
                .collect();
                if !parts.is_empty() {
                    text = parts.join("   ");
                }
            } else if j.state == Paused
                && let Some(done) = done
            {
                text = format!("{done}   {text}");
            }
            side = text.chars().count() as f32 * 7.6 + 8.;
            let r = Rect::new(end - side, y, side, 20.);
            label(c, r, &text, color, 13., SEMIBOLD, Align::End);
        }
        let title = Rect::new(x, y, end - side - 16. - x, 20.);
        label(c, title, &name(j), TITLE, 13., MEDIUM, Align::Start);

        let live = matches!(j.state, Running | Paused);
        if let Some(f) = fraction(j).filter(|_| live) {
            let track = Rect::new(x, y + 25., end - x, 8.);
            c.shape(Shape::rect(track).radius(4.).fill(hexa(0xffffff73)));
            let fill = if j.state == Running { ORANGE } else { DIM };
            let done = (track.w * f).max(8.);
            block(c, Rect { w: done, ..track }, fill, 4.);
        } else {
            let r = Rect::new(x, y + 20., end - x, 17.);
            let place = j.destination.display().to_string();
            let text = j.error.as_deref().unwrap_or(&place);
            label(c, r, text, DIM, 12., REGULAR, Align::Start);
        }
        // After the row's buttons, which are found first.
        let hit = if self.cursor == Some(j.id) {
            Hit::Inspect(j.id)
        } else {
            Hit::Select(j.id)
        };
        self.hits.push((r, hit));
    }
    /// Artwork, source and title. Returns the left column's width and its end.
    fn summary(
        &self,
        c: &mut Canvas,
        w: f32,
        image: Option<&figleaf::Image>,
        title: &str,
        source: &str,
    ) -> (f32, f32) {
        let width = (w * 0.36).min(340.);
        let art = Rect::new(20., LIST + 16., width, width * 9. / 16.);
        cover(c, art, image, 8.);
        let y = art.y + art.h + 12.;
        let r = Rect::new(20., y, width, 17.);
        label(c, r, source, DIM, 12., REGULAR, Align::Start);
        let r = Rect::new(20., y + 21., width, 40.);
        c.text(
            Text::new(title, r)
                .font(SEMIBOLD)
                .size(15., 20.)
                .wrap()
                .max_lines(2)
                .text_truncation(TextTruncation::Ending)
                .clip(r)
                .color(hex(WHITE)),
        );
        (width, y + 61.)
    }
    fn formats(&mut self, c: &mut Canvas, w: f32, bottom: f32) {
        let d = self.draft.clone().unwrap();
        let host = url::Url::parse(&d.url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_default();
        let (left, _) = self.summary(c, w, d.image.as_ref(), &d.title, &host);
        let x = 20. + left + 16.;
        let (top, height) = (LIST + 8., 38.);
        let rows = (((bottom - top) / height) as usize).max(1);
        self.choice = self.choice.min(d.options.len().saturating_sub(1));
        let first = (self.choice + 1).saturating_sub(rows);
        for (row, (i, (text, _))) in d
            .options
            .iter()
            .enumerate()
            .skip(first)
            .take(rows)
            .enumerate()
        {
            let r = Rect::new(x, top + row as f32 * height, w - x - 8., height);
            if self.contains(r) {
                block(c, r, HOVER, 10.);
            }
            if i == self.choice {
                c.shape(
                    Shape::rect(r)
                        .radius(10.)
                        .stroke(2., hex(0xffffff), StrokeAlign::Inside),
                );
            }
            let inner = Rect::new(r.x + 12., r.y, r.w - 24., r.h);
            label(c, inner, text, TITLE, 13., MEDIUM, Align::Start);
            self.hits.push((r, Hit::Choose(i)));
        }
    }
    fn details(&mut self, c: &mut Canvas, w: f32) {
        let j = self.job(self.selected).unwrap().clone();
        let host = j.source_host.clone().unwrap_or_default();
        let (left, end) = self.summary(c, w, self.covers.get(&j.id), &name(&j), &host);
        if j.state == Failed && j.backend == yt_download::Backend::YtDlp && !j.published {
            self.button(
                c,
                Rect::new(20., end + 14., 160., 26.),
                "Retry with Cookie Jar",
                Hit::Control(j.id, Action::RetryWithJar),
            );
        }
        let x = 20. + left + 28.;
        let width = w - x - 20.;
        let (state, color) = status(&j);
        let mut fields = vec![
            ("Status", state.to_string(), color),
            (
                "Format",
                j.resolved_format
                    .clone()
                    .or_else(|| j.format.clone())
                    .unwrap_or_else(|| "Best available".into()),
                TITLE,
            ),
            (
                "Engine",
                match j.backend {
                    yt_download::Backend::YtDlp => "yt-dlp",
                    yt_download::Backend::Native => "Native",
                }
                .into(),
                TITLE,
            ),
        ];
        if let Some(p) = j.progress {
            let total = p.total.map(bytes).unwrap_or_else(|| "Unknown".into());
            let text = format!("{} / {total}", bytes(p.bytes));
            fields.push(("Transferred", text, TITLE));
        }
        let mut y = LIST + 8.;
        for (key, val, color) in fields {
            let r = Rect::new(x, y, 88., 32.);
            label(c, r, key, DIM, 12., REGULAR, Align::Start);
            let r = Rect::new(x + 92., y, width - 92., 32.);
            label(c, r, &val, color, 13., MEDIUM, Align::Start);
            block(c, Rect::new(x, y + 32., width, 1.), LINE, 0.);
            y += 33.;
        }
        for (key, val) in [
            ("Destination", j.destination.display().to_string()),
            ("Error", j.error.clone().unwrap_or_default()),
        ] {
            if val.is_empty() {
                continue;
            }
            let r = Rect::new(x, y + 8., width, 17.);
            label(c, r, key, DIM, 12., REGULAR, Align::Start);
            let r = Rect::new(x, y + 27., width, 51.);
            c.text(
                Text::new(&val, r)
                    .size(13., 17.)
                    .wrap()
                    .max_lines(3)
                    .text_truncation(TextTruncation::Ending)
                    .clip(r)
                    .color(hex(TITLE)),
            );
            y += 78.;
        }
    }
}
fn cap_width(key: &str) -> f32 {
    // The design's caps: 21 for one symbol, 26 for two, 47 for "space".
    match key.chars().count() {
        1 => 21.,
        2 => 26.,
        3 => 32.,
        _ => 47.,
    }
}
fn command_width(key: &str, text: &str) -> f32 {
    cap_width(key) + 6. + advance(text) + 6.
}
/// The four-bar mark from the design's header, a 15 by 12 vector.
fn mark(c: &mut Canvas, x: f32, y: f32) {
    let bars = [(0., 4., 9.), (5., 0., 12.), (10., 2., 10.), (15., 5., 8.)];
    let path = bars
        .iter()
        .fold(VectorPath::new(WindingRule::None), |p, (x, a, b)| {
            p.move_to([*x, *a]).line_to([*x, *b])
        });
    c.shape(
        Shape::vector(Rect::new(0., 0., 15., 12.), vec![path])
            .stroke(1.8, hex(TEAL), StrokeAlign::Center)
            .stroke_cap(StrokeCap::Round)
            .transform(Transform::translation(x, y)),
    );
}
/// The Return symbol, which the system font does not cover.
fn return_arrow(c: &mut Canvas, x: f32, y: f32) {
    let path = VectorPath::new(WindingRule::None)
        .move_to([10., 0.])
        .line_to([10., 5.])
        .line_to([0., 5.])
        .move_to([3., 2.])
        .line_to([0., 5.])
        .line_to([3., 8.]);
    c.shape(
        Shape::vector(Rect::new(0., 0., 10., 8.), vec![path])
            .stroke(1.2, hex(WHITE), StrokeAlign::Center)
            .stroke_cap(StrokeCap::Round)
            .transform(Transform::translation(x, y)),
    );
}
/// The design's play glyph: its exported outline, turned to point right.
fn play(c: &mut Canvas, x: f32, y: f32) {
    let path = VectorPath::new(WindingRule::NonZero)
        .move_to([12.2457, 0.3944])
        .cubic_to([12.6459, -0.1315], [13.437, -0.1315], [13.8372, 0.3944])
        .line_to([24.3769, 14.2432])
        .cubic_to([24.8779, 14.9015], [24.4084, 15.8488], [23.5811, 15.8488])
        .line_to([2.5018, 15.8488])
        .cubic_to([1.6745, 15.8488], [1.205, 14.9015], [1.7061, 14.2432])
        .line_to([12.2457, 0.3944])
        .close();
    // The outline sits inset by (1.46, 0.65) in a 29 by 22 box, rotated by 90°.
    c.shape(
        Shape::vector(Rect::new(0., 0., 26.083, 19.3488), vec![path])
            .fill(hex(0xd9d9d9))
            .shadow(figleaf::Shadow::drop(hexa(0x000000ff), [0., 2.], 1.5))
            .transform(Transform::new([
                [0., -1., x + 22. - 0.65],
                [1., 0., y + 1.46],
            ])),
    );
}
fn cover(c: &mut Canvas, r: Rect, image: Option<&figleaf::Image>, radius: f32) {
    if let Some(img) = image {
        c.shape(
            Shape::rect(r)
                .radius(radius)
                .paint(figleaf::Paint::Image(figleaf::ImagePaint::new(img.clone()))),
        );
    } else {
        block(c, r, 0x26272d, radius);
    }
}
