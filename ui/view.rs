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
    Filter(usize),
    Control(u64, Action),
    Reveal(u64),
    Run,
}
#[derive(Default)]
pub struct View {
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
                    block(&mut c, r(24., y + 62., w - 338., 4.), LINE, 2.);
                    block(&mut c, r(24., y + 62., (w - 338.) * f, 4.), color, 2.);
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
                r(24., y + 9., w - 338., 26.),
                main,
                WHITE,
                15.,
                true,
                false,
            );
            label(
                &mut c,
                r(24., y + 35., w - 338., 21.),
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
