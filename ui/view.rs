use figleaf::{Canvas, Rect, Shape, Text, hex, paint::Align::*};
use yt_download::{Action, Snapshot, State::*};
const BG: u32 = 0x16191e;
const PANEL: u32 = 0x20242b;
const DIM: u32 = 0xa0abb9;
const WHITE: u32 = 0xf2f5fa;
const MINT: u32 = 0x65e2bc;
const LINE: u32 = 0x30363f;
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    Paste,
    Setup,
    Inspect(u64),
    Close,
    Choose(usize),
    Page(usize),
    Filter(usize),
    Control(u64, Action),
    Reveal(u64),
    Run,
}
#[derive(Default)]
pub struct View {
    pub draft: Option<crate::Draft>,
    pub selected: Option<u64>,
    pub page: usize,
    pub covers: std::collections::HashMap<u64, figleaf::Image>,
    pub jobs: Vec<Snapshot>,
    pub filter: usize,
    pub offset: usize,
    pub message: String,
    pub mouse: (f32, f32),
    hits: Vec<(Rect, Hit)>,
    max: usize,
}
fn block(c: &mut Canvas, r: Rect, color: u32, radius: f32) {
    c.shape(Shape::rect(r).radius(radius).fill(hex(color)));
}
fn label(c: &mut Canvas, r: Rect, s: &str, color: u32, size: f32, bold: bool, center: bool) {
    c.text(
        Text::new(s, r)
            .font(usize::from(bold))
            .size(size, size + 5.)
            .align(if center { Center } else { Start }, Center)
            .clip(r)
            .color(hex(color)),
    );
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
impl View {
    fn contains(&self, r: Rect) -> bool {
        let (x, y) = self.mouse;
        x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
    }
    pub fn hit(&self) -> Option<Hit> {
        self.hits
            .iter()
            .find(|(r, _)| self.contains(*r))
            .map(|(_, h)| *h)
    }
    pub fn scroll(&mut self, delta: isize) {
        self.offset = self.offset.saturating_add_signed(delta).min(self.max)
    }
    fn button(&mut self, c: &mut Canvas, r: Rect, title: &str, hit: Hit) {
        let hover = self.contains(r);
        let (bg, fg) = match hit {
            Hit::Paste => (if hover { 0x92f4d7 } else { MINT }, BG),
            Hit::Filter(i) if i == self.filter => (0x293f3d, MINT),
            Hit::Filter(_) => (if hover { LINE } else { PANEL }, DIM),
            _ => (if hover { 0x424b57 } else { LINE }, WHITE),
        };
        block(c, r, bg, 7.);
        label(c, r, title, fg, 13., true, true);
        self.hits.push((r, hit));
    }
    pub fn draw(&mut self, w: f32, h: f32) -> Canvas {
        self.hits.clear();
        let mut c = Canvas::new();
        let r = Rect::new;
        block(&mut c, r(0., 0., w, h), BG, 0.);
        if self.draft.is_some()
            || self
                .selected
                .is_some_and(|id| self.jobs.iter().any(|j| j.id == id))
        {
            self.panel(&mut c, w, h);
            return c;
        }
        block(&mut c, r(0., 0., w, 109.), PANEL, 0.);
        label(
            &mut c,
            r(24., 13., 260., 35.),
            "Downloads",
            WHITE,
            23.,
            true,
            false,
        );
        self.button(
            &mut c,
            r(w - 160., 16., 136., 32.),
            "+   Paste URL",
            Hit::Paste,
        );
        self.button(
            &mut c,
            r(w - 303., 16., 132., 32.),
            "Set up browser",
            Hit::Setup,
        );
        for (i, title) in ["All", "Active", "On hold", "Finished"].iter().enumerate() {
            let count = self.jobs.iter().filter(|j| i == 0 || group(j) == i).count();
            self.button(
                &mut c,
                r(20. + i as f32 * 112., 66., 108., 28.),
                &format!("{title}   {count}"),
                Hit::Filter(i),
            );
        }
        if self
            .jobs
            .iter()
            .any(|j| matches!(j.state, Queued | Running | Recording))
        {
            self.button(&mut c, r(w - 126., 66., 102., 28.), "Run queue", Hit::Run);
        }
        let items: Vec<_> = self
            .jobs
            .iter()
            .enumerate()
            .filter(|(_, j)| self.filter == 0 || group(j) == self.filter)
            .map(|(i, _)| i)
            .collect();
        let rows = ((h - 145.) / 80.) as usize;
        self.max = items.len().saturating_sub(rows);
        self.scroll(0);
        if items.is_empty() {
            let empty = self.jobs.is_empty();
            label(
                &mut c,
                r(0., h / 2. - 36., w, 50.),
                "↓",
                MINT,
                40.,
                true,
                true,
            );
            label(
                &mut c,
                r(0., h / 2. + 20., w, 28.),
                if empty {
                    "Your queue is empty"
                } else {
                    "No matching downloads"
                },
                WHITE,
                18.,
                true,
                true,
            );
            label(
                &mut c,
                r(0., h / 2. + 52., w, 24.),
                if empty {
                    "Copy a video link, then press ⌘V to choose where to save it."
                } else {
                    "Select All to see the entire queue."
                },
                DIM,
                14.,
                false,
                true,
            );
        }
        for (row, index) in items.iter().skip(self.offset).take(rows).enumerate() {
            let j = &self.jobs[*index];
            let id = j.id;
            let y = 109. + row as f32 * 80.;
            let row_rect = r(0., y, w - 165., 79.);
            if self.contains(row_rect) {
                block(&mut c, r(0., y, w, 79.), PANEL, 0.)
            }
            self.hits.push((row_rect, Hit::Inspect(id)));
            cover(&mut c, r(24., y + 13., 96., 54.), self.covers.get(&id));
            let (status, color, title, hit) = match j.state {
                Running => (
                    "Downloading",
                    MINT,
                    "Pause",
                    Hit::Control(id, Action::Pause),
                ),
                Queued => ("Queued", DIM, "Pause", Hit::Control(id, Action::Pause)),
                Paused => (
                    "Paused",
                    0xf2bf71,
                    "Resume",
                    Hit::Control(id, Action::Resume),
                ),
                Failed => ("Failed", 0xff8c84, "Retry", Hit::Control(id, Action::Retry)),
                Cancelled => ("Cancelled", DIM, "Retry", Hit::Control(id, Action::Retry)),
                Archived => (
                    "In archive",
                    0xc2abfb,
                    "Get again",
                    Hit::Control(id, Action::Again),
                ),
                Done => ("Finished", MINT, "Reveal", Hit::Reveal(id)),
                Recording => ("Recording", DIM, "", Hit::Run),
            };
            let name = j
                .destination
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            let main = j.title.as_deref().unwrap_or(&name);
            let detail = if let Some(err) = &j.error {
                err.clone()
            } else if let Some(p) = j.progress {
                let mut s = bytes(p.bytes);
                if let Some(t) = p.total.filter(|n| *n > 0) {
                    let f = (p.bytes as f32 / t as f32).min(1.);
                    s += &format!(" of {}    {:.0}%", bytes(t), f * 100.);
                    block(&mut c, r(134., y + 62., w - 448., 4.), LINE, 2.);
                    block(&mut c, r(134., y + 62., (w - 448.) * f, 4.), color, 2.);
                }
                if j.state == Running {
                    if let Some(rate) = p.bytes_per_second {
                        s += &format!("    {}/s", bytes(rate as u64))
                    }
                    if let Some(t) = p.eta_seconds {
                        s += &format!("    {}:{:02} left", t / 60, t % 60)
                    }
                }
                s
            } else {
                j.destination.display().to_string()
            };
            label(
                &mut c,
                r(134., y + 9., w - 448., 26.),
                main,
                WHITE,
                15.,
                true,
                false,
            );
            label(
                &mut c,
                r(134., y + 35., w - 448., 21.),
                &detail,
                DIM,
                12.,
                false,
                false,
            );
            block(&mut c, r(w - 288., y + 36., 7., 7.), color, 3.5);
            label(
                &mut c,
                r(w - 273., y + 24., 107., 31.),
                status,
                color,
                13.,
                false,
                false,
            );
            let cancel = matches!(j.state, Queued | Paused | Running);
            if !title.is_empty() {
                self.button(
                    &mut c,
                    r(w - 154., y + 25., if cancel { 90. } else { 130. }, 30.),
                    title,
                    hit,
                );
            }
            if cancel {
                self.button(
                    &mut c,
                    r(w - 56., y + 25., 32., 30.),
                    "×",
                    Hit::Control(id, Action::Cancel),
                );
            }
            block(&mut c, r(24., y + 79., w - 48., 1.), LINE, 0.);
        }
        if self.max > 0 {
            let track = h - 146.;
            let len = track * rows as f32 / items.len() as f32;
            block(
                &mut c,
                r(
                    w - 6.,
                    110. + (track - len) * self.offset as f32 / self.max as f32,
                    4.,
                    len,
                ),
                DIM,
                2.,
            )
        }
        block(&mut c, r(0., h - 36., w, 36.), PANEL, 0.);
        let speed = self
            .jobs
            .iter()
            .filter(|j| j.state == Running)
            .filter_map(|j| j.progress?.bytes_per_second)
            .sum::<f64>();
        let summary = format!(
            "{} downloads     ·     {} downloading     ·     {}/s",
            self.jobs.len(),
            self.jobs.iter().filter(|j| j.state == Running).count(),
            bytes(speed as u64)
        );
        label(
            &mut c,
            r(24., h - 36., w - 48., 36.),
            if self.message.is_empty() {
                &summary
            } else {
                &self.message
            },
            DIM,
            12.,
            false,
            false,
        );
        c
    }
}

fn cover(c: &mut Canvas, r: Rect, image: Option<&figleaf::Image>) {
    if let Some(img) = image {
        c.shape(
            Shape::rect(r)
                .radius(7.)
                .paint(figleaf::Paint::Image(figleaf::ImagePaint::new(img.clone()))),
        );
    } else {
        block(c, r, LINE, 7.);
        label(c, r, "▶", DIM, 16., false, true);
    }
}
impl View {
    fn panel(&mut self, c: &mut Canvas, w: f32, h: f32) {
        let r = Rect::new;
        let picker = self.draft.is_some();
        block(c, r(0., 0., w, 64.), PANEL, 0.);
        label(
            c,
            r(24., 12., 360., 40.),
            if picker {
                "Choose format"
            } else {
                "Download details"
            },
            WHITE,
            21.,
            true,
            false,
        );
        self.button(
            c,
            r(w - 108., 16., 84., 32.),
            if picker { "Cancel" } else { "Back" },
            Hit::Close,
        );
        let left = (w * 0.38).min(350.);
        let right = left + 52.;
        let width = w - right - 24.;
        let art = r(24., 88., left, left * 9. / 16.);
        let (title, subtitle) = if let Some(d) = &self.draft {
            cover(c, art, d.image.as_ref());
            (
                d.title.clone(),
                url::Url::parse(&d.url)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_string))
                    .unwrap_or_default(),
            )
        } else {
            let j = self
                .jobs
                .iter()
                .find(|j| Some(j.id) == self.selected)
                .unwrap();
            cover(c, art, self.covers.get(&j.id));
            (
                j.title.clone().unwrap_or_else(|| {
                    j.destination
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into()
                }),
                j.source_host.clone().unwrap_or_default(),
            )
        };
        let base = art.y + art.h + 10.;
        label(c, r(24., base, left, 26.), &title, WHITE, 16., true, false);
        label(
            c,
            r(24., base + 27., left, 21.),
            &subtitle,
            DIM,
            13.,
            false,
            false,
        );
        if let Some(d) = self.draft.clone() {
            let count = ((h - 186.) / 45.).floor().max(1.) as usize;
            let pages = d.options.len().div_ceil(count);
            self.page = self.page.min(pages.saturating_sub(1));
            label(
                c,
                r(right, 77., width, 29.),
                "Select a stream to save as MKV",
                MINT,
                14.,
                true,
                false,
            );
            for (row, (i, (name, _))) in d
                .options
                .iter()
                .enumerate()
                .skip(self.page * count)
                .take(count)
                .enumerate()
            {
                let rect = r(right, 114. + row as f32 * 45., width, 38.);
                block(
                    c,
                    rect,
                    if self.contains(rect) { 0x35524e } else { PANEL },
                    7.,
                );
                label(
                    c,
                    r(right + 13., rect.y, width - 44., 38.),
                    name,
                    WHITE,
                    14.,
                    i == 0,
                    false,
                );
                label(c, r(w - 53., rect.y, 24., 38.), "›", MINT, 20., false, true);
                self.hits.push((rect, Hit::Choose(i)));
            }
            if pages > 1 {
                if self.page > 0 {
                    self.button(
                        c,
                        r(right, h - 69., 76., 29.),
                        "Previous",
                        Hit::Page(self.page - 1),
                    );
                }
                label(
                    c,
                    r(right + 82., h - 69., width - 164., 29.),
                    &format!("{} / {pages}", self.page + 1),
                    DIM,
                    13.,
                    false,
                    true,
                );
                if self.page + 1 < pages {
                    self.button(
                        c,
                        r(w - 100., h - 69., 76., 29.),
                        "Next",
                        Hit::Page(self.page + 1),
                    );
                }
            }
            label(
                c,
                r(24., h - 32., w - 48., 26.),
                &self.message,
                DIM,
                12.,
                false,
                false,
            );
        } else {
            let j = self
                .jobs
                .iter()
                .find(|j| Some(j.id) == self.selected)
                .unwrap();
            if j.state == Failed && j.backend == yt_download::Backend::YtDlp && !j.published {
                let id = j.id;
                self.button(
                    c,
                    r(24., base + 62., left, 34.),
                    "Retry with Cookie Jar",
                    Hit::Control(id, Action::RetryWithJar),
                );
            }
            let j = self
                .jobs
                .iter()
                .find(|j| Some(j.id) == self.selected)
                .unwrap();
            let mut fields = vec![
                ("Status", format!("{:?}", j.state)),
                (
                    "Format",
                    j.resolved_format
                        .clone()
                        .or_else(|| j.format.clone())
                        .unwrap_or_else(|| "Best available".into()),
                ),
                (
                    "Engine",
                    match j.backend {
                        yt_download::Backend::YtDlp => "yt-dlp",
                        yt_download::Backend::Native => "Native",
                    }
                    .into(),
                ),
            ];
            if let Some(p) = j.progress {
                fields.push((
                    "Transferred",
                    format!(
                        "{} / {}",
                        bytes(p.bytes),
                        p.total.map(bytes).unwrap_or_else(|| "Unknown".into())
                    ),
                ));
            }
            let mut y = 87.;
            for (key, val) in fields {
                label(c, r(right, y, 105., 34.), key, DIM, 13., false, false);
                label(
                    c,
                    r(right + 106., y, width - 106., 34.),
                    &val,
                    WHITE,
                    14.,
                    true,
                    false,
                );
                block(c, r(right, y + 34., width, 1.), LINE, 0.);
                y += 37.;
            }
            for (key, val) in [
                ("Destination", j.destination.display().to_string()),
                ("Error", j.error.clone().unwrap_or_default()),
            ] {
                if val.is_empty() {
                    continue;
                }
                label(c, r(right, y, width, 30.), key, DIM, 13., false, false);
                let rect = r(right, y + 30., width, 56.);
                c.text(
                    Text::new(&val, rect)
                        .size(14., 18.)
                        .wrap()
                        .clip(rect)
                        .color(hex(WHITE)),
                );
                y += 92.;
            }
        }
    }
}
