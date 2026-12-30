mod browser;
mod preview;
use preview::Draft;
mod gpu;
mod titlebar;
mod view;
use anyhow::{Result, ensure};
use gpu::Gpu;
use std::{
    process::Command,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};
use view::{Hit, View};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::*,
    event_loop::*,
    platform::macos::WindowAttributesExtMacOS,
    window::{Window, WindowId},
};
use yt_download::{Action, Download, Manager, Snapshot, State};

/// The window's opening size: the design's 680-point width and five rows.
const SIZE: [f32; 2] = [680., 416.];

fn enqueue(manager: &Manager, draft: &Draft, index: usize) -> Result<bool> {
    let output=Command::new("osascript").args(["-e",r#"POSIX path of (choose file name with prompt "Save download as" default name "Video.mkv" default location (path to downloads folder))"#]).output()?;
    if !output.status.success() {
        ensure!(
            String::from_utf8_lossy(&output.stderr).contains("-128"),
            "Could not open the save dialog"
        );
        return Ok(false);
    }
    let mut dest = String::from_utf8(output.stdout)?.trim_end().to_owned();
    if !dest.ends_with(".mkv") {
        dest.push_str(".mkv")
    }
    let mut request = Download::new(&draft.url, dest);
    request.format = draft.options[index].1.clone();
    let id = manager.enqueue(request)?;
    if let Some(img) = &draft.image {
        let _ = preview::save(manager, id, img);
    }
    Ok(true)
}
enum Update {
    Queue(Vec<Snapshot>, String),
    Cover(u64, figleaf::Image),
    Draft(Draft),
    Close,
}
fn controller(manager: Manager, rx: mpsc::Receiver<Hit>, tx: mpsc::Sender<Update>) {
    let mut task: Option<thread::JoinHandle<Result<()>>> = None;
    let mut start = false;
    let mut message = String::new();
    let mut previous = None;
    let mut known = std::collections::HashSet::new();
    let mut draft: Option<Draft> = None;
    let mut loading: Option<thread::JoinHandle<Result<Draft>>> = None;
    loop {
        match rx.recv_timeout(Duration::from_millis(300)) {
            Ok(hit) => {
                message.clear();
                let result = (|| -> Result<bool> {
                    match hit {
                        Hit::Setup => {
                            let path = browser::install(&browser::home()?)?;
                            Command::new("open").arg(path).spawn()?;
                            message="Extensions → Developer mode → Load unpacked → select the extension folder.".into();
                            Ok(false)
                        }
                        Hit::Paste => {
                            if loading.is_none() && draft.is_none() {
                                message = "Reading formats…".into();
                                loading = Some(thread::spawn(Draft::load));
                            }
                            Ok(false)
                        }
                        Hit::Close => {
                            draft = None;
                            Ok(false)
                        }
                        Hit::Choose(index) => {
                            if let Some(d) = &draft
                                && index < d.options.len()
                                && enqueue(&manager, d, index)?
                            {
                                draft = None;
                                let _ = tx.send(Update::Close);
                                return Ok(true);
                            }
                            Ok(false)
                        }
                        Hit::Run => Ok(true),
                        Hit::Control(id, a) => {
                            manager.control(id, a)?;
                            Ok(matches!(
                                a,
                                Action::Retry
                                    | Action::RetryWithJar
                                    | Action::Again
                                    | Action::Resume
                            ))
                        }
                        Hit::Reveal(id) => {
                            if let Some(j) = manager
                                .snapshot()?
                                .iter()
                                .find(|j| j.id == id && j.state == State::Done)
                            {
                                ensure!(
                                    Command::new("open")
                                        .arg("-R")
                                        .arg(&j.destination)
                                        .status()?
                                        .success(),
                                    "Could not reveal movie"
                                );
                            }
                            Ok(false)
                        }
                        _ => Ok(false),
                    }
                })();
                match result {
                    Ok(run) => start |= run,
                    Err(e) => message = e.to_string(),
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(_) => {}
        }
        if task.as_ref().is_some_and(|t| t.is_finished())
            && let Err(e) = task
                .take()
                .unwrap()
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Worker stopped")))
        {
            message = e.to_string()
        }
        if start && task.is_none() {
            task = Some(manager.spawn(2));
            start = false;
        }
        if loading.as_ref().is_some_and(|t| t.is_finished()) {
            match loading
                .take()
                .unwrap()
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Inspection stopped")))
            {
                Ok(d) => {
                    message.clear();
                    let _ = tx.send(Update::Draft(d.clone()));
                    draft = Some(d);
                }
                Err(e) => message = e.to_string(),
            }
        }
        let jobs = match manager.snapshot() {
            Ok(j) => j,
            Err(e) => {
                message = e.to_string();
                vec![]
            }
        };
        for j in &jobs {
            if known.insert(j.id)
                && let Some(img) = preview::cached(&manager, j.id)
            {
                let _ = tx.send(Update::Cover(j.id, img));
            }
        }
        let next = (jobs, message.clone());
        if previous.as_ref() != Some(&next) {
            if tx
                .send(Update::Queue(next.0.clone(), next.1.clone()))
                .is_err()
            {
                break;
            }
            previous = Some(next)
        }
    }
}
struct App {
    view: View,
    window: Option<Arc<Window>>,
    gpu: Option<Gpu>,
    tx: mpsc::Sender<Hit>,
    rx: mpsc::Receiver<Update>,
    cmd: bool,
    wheel: f32,
    pressed: Option<Hit>,
}
impl App {
    fn key(&mut self, event: &KeyEvent) {
        use winit::keyboard::{Key, NamedKey::*};
        let hit = if self.cmd {
            if event.repeat {
                return;
            }
            match event.logical_key.to_text() {
                Some("v") => Some(Hit::Paste),
                Some("b") => Some(Hit::Setup),
                Some("r") => Some(Hit::Run),
                _ => None,
            }
        } else {
            match event.logical_key {
                Key::Named(ArrowUp) => return self.view.step(-1),
                Key::Named(ArrowDown) => return self.view.step(1),
                _ if event.repeat => None,
                Key::Named(Escape) => Some(Hit::Close),
                Key::Named(Enter) => self.view.enter(),
                Key::Named(Space) => self.view.space(),
                Key::Named(Backspace) => self.view.delete(),
                _ => None,
            }
        };
        if let Some(hit) = hit {
            self.action(hit)
        }
    }
    fn action(&mut self, h: Hit) {
        match h {
            Hit::Select(id) => {
                self.view.cursor = Some(id);
                return;
            }
            Hit::Inspect(id) => {
                self.view.cursor = Some(id);
                self.view.selected = Some(id);
                return;
            }
            Hit::Close => {
                self.view.selected = None;
                self.view.draft = None;
            }
            Hit::Paste if self.view.draft.is_some() => return,
            _ => {}
        }
        if let Hit::Filter(i) = h {
            self.view.filter = i;
            self.view.offset = 0;
        } else {
            if h == Hit::Paste {
                self.view.filter = 0;
                self.view.offset = 0;
            }
            let _ = self.tx.send(h);
        }
    }
}
impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let w = Arc::new(
            el.create_window(
                Window::default_attributes()
                    .with_title("yt-download")
                    .with_title_hidden(true)
                    .with_titlebar_transparent(true)
                    .with_fullsize_content_view(true)
                    .with_inner_size(LogicalSize::new(SIZE[0], SIZE[1]))
                    .with_min_inner_size(LogicalSize::new(640, 360)),
            )
            .unwrap(),
        );
        titlebar::centre_buttons(&w, view::HEADER);
        self.gpu = Some(Gpu::new(Some(w.clone())));
        self.window = Some(w)
    }
    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        for update in self.rx.try_iter() {
            match update {
                Update::Draft(d) => {
                    self.view.draft = Some(d);
                    self.view.selected = None;
                    self.view.choice = 0;
                }
                Update::Close => self.view.draft = None,
                Update::Cover(id, img) => {
                    self.view.covers.insert(id, img);
                }
                Update::Queue(jobs, msg) => {
                    self.view.jobs = jobs.into_iter().rev().collect();
                    self.view.message = msg;
                }
            }
            if let Some(w) = &self.window {
                w.request_redraw()
            }
        }
        el.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + Duration::from_millis(150),
        ));
    }
    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, e: WindowEvent) {
        let w = self.window.as_ref().unwrap().clone();
        let scale = w.scale_factor();
        match e {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::RedrawRequested => {
                let size = w.inner_size().to_logical::<f32>(scale);
                let canvas = self.view.draw(size.width, size.height);
                self.gpu.as_mut().unwrap().draw(&canvas, &w);
                return;
            }
            WindowEvent::CursorMoved { position, .. } => {
                let old = self.view.hit();
                self.view.mouse = position.to_logical::<f32>(scale).into();
                if old == self.view.hit() {
                    return;
                }
            }
            WindowEvent::MouseInput {
                button: MouseButton::Left,
                state,
                ..
            } => {
                if state.is_pressed() {
                    self.pressed = self.view.hit();
                    if self.pressed.is_none() && self.view.mouse.1 < view::HEADER {
                        let _ = w.drag_window();
                    }
                } else if let Some(hit) = self.pressed.take()
                    && self.view.hit() == Some(hit)
                {
                    self.action(hit)
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                self.wheel -= match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => (p.y / scale / 64.) as f32,
                };
                self.view.scroll(self.wheel as isize);
                self.wheel = self.wheel.fract();
            }
            WindowEvent::ModifiersChanged(m) => self.cmd = m.state().super_key(),
            WindowEvent::KeyboardInput { event, .. } if event.state.is_pressed() => {
                self.key(&event)
            }
            // AppKit puts the buttons back when it lays the title bar out.
            WindowEvent::Resized(_) => titlebar::centre_buttons(&w, view::HEADER),
            _ => return,
        }
        w.request_redraw();
    }
}
fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--native-host") => return browser::serve(args.next()),
        Some("--drain") => return Manager::open_default()?.run(2),
        Some("--setup-browser") => {
            println!("{}", browser::install(&browser::home()?)?.display());
            return Ok(());
        }
        _ => {}
    }

    if let Some(dir) = std::env::args()
        .nth(1)
        .filter(|s| s.starts_with("--capture="))
    {
        return capture(std::path::Path::new(&dir[10..]));
    }
    let manager = Manager::open_default()?;
    let (tx, commands) = mpsc::channel();
    let (updates, rx) = mpsc::channel();
    thread::spawn(move || controller(manager, commands, updates));
    EventLoop::new()?.run_app(&mut App {
        view: View::default(),
        window: None,
        gpu: None,
        tx,
        rx,
        cmd: false,
        wheel: 0.,
        pressed: None,
    })?;
    Ok(())
}
fn capture(dir: &std::path::Path) -> Result<()> {
    use State::*;
    std::fs::create_dir_all(dir)?;
    let mut gpu = Gpu::new(None);
    let mut view = View::default();
    gpu.capture(&view.draw(SIZE[0], SIZE[1]), SIZE, &dir.join("empty.png"));
    for (i, (name, state)) in [
        ("Night trains across Norway", Running),
        ("Colour grading workshop", Paused),
        ("The lighthouse keeper", Queued),
        ("Field recordings • Session 04", Failed),
        ("A walk through Kyoto", Done),
    ]
    .into_iter()
    .enumerate()
    {
        if i != 3 {
            view.covers.insert(i as u64, fixture(i));
        }
        view.jobs.push(Snapshot {
            id: i as u64,
            backend: yt_download::Backend::YtDlp,
            resolved_format: Some("1920×1080 · avc1 · aac".into()),
            source_host: Some("example.org".into()),
            format: Some("137+ba".into()),
            title: Some(name.into()),
            destination: format!("Downloads/{name}.mkv").into(),
            state,
            error: (state == Failed).then(|| "yt-dlp extraction failed".into()),
            published: state == Done,
            progress: (i < 2).then_some(yt_download::Progress {
                bytes: if i == 0 { 681000000 } else { 240000000 },
                total: Some(1120000000),
                bytes_per_second: Some(8200000.),
                eta_seconds: Some(54),
            }),
        });
    }
    gpu.capture(&view.draw(SIZE[0], SIZE[1]), SIZE, &dir.join("queue.png"));
    view.mouse = (600., 80.);
    gpu.capture(&view.draw(SIZE[0], SIZE[1]), SIZE, &dir.join("hover.png"));
    assert_eq!(view.hit(), Some(Hit::Control(0, Action::Pause)));
    view.mouse = (0., 0.);
    view.message = "Reading formats…".into();
    gpu.capture(
        &view.draw(640., 360.),
        [640., 360.],
        &dir.join("narrow.png"),
    );
    view.message.clear();
    view.filter = 2;
    gpu.capture(&view.draw(SIZE[0], SIZE[1]), SIZE, &dir.join("held.png"));
    view.selected = Some(3);
    gpu.capture(&view.draw(SIZE[0], SIZE[1]), SIZE, &dir.join("failed.png"));
    view.selected = Some(0);
    gpu.capture(
        &view.draw(SIZE[0], SIZE[1]),
        SIZE,
        &dir.join("inspector.png"),
    );
    view.draft = Some(Draft::from_info(
        "https://example.org/watch".into(),
        yt_download::Inspection {
            metadata: serde_json::json!({"title":"Night trains across Norway"}),
            formats: serde_json::json!([
 {"format_id":"140","vcodec":"none","acodec":"aac","ext":"m4a"},
 {"format_id":"22","height":720,"vcodec":"avc1","acodec":"aac","ext":"mp4"},
 {"format_id":"137","height":1080,"vcodec":"avc1","acodec":"none","ext":"mp4"},
 {"format_id":"313","height":2160,"vcodec":"vp9","acodec":"none","ext":"webm"}]),
        },
    ));
    view.draft.as_mut().unwrap().image = Some(fixture(0));
    gpu.capture(&view.draw(SIZE[0], SIZE[1]), SIZE, &dir.join("formats.png"));
    Ok(())
}

// Synthetic landscape artwork for offscreen fixtures only.
fn fixture(index: usize) -> figleaf::Image {
    let mut pixels = vec![];
    let sky = [
        [68., 105., 170.],
        [193., 88., 82.],
        [48., 144., 150.],
        [0.; 3],
        [175., 110., 165.],
    ][index];
    for y in 0..180 {
        for x in 0..320 {
            let (a, b) = (x as f32, y as f32);
            let mut col = sky.map(|v| (v + b * 0.72) as u8);
            if (a - 225. + index as f32 * 25.).powi(2) + (b - 61.).powi(2) < 24. * 24. {
                col = [255, 226, 176]
            }
            for layer in 0..4 {
                let l = layer as f32;
                if b > 90.
                    + 18. * l
                    + 24. * (a / 55. + l + index as f32).sin()
                    + 8. * (a / 14. + 2. * l).cos()
                {
                    col = sky.map(|v| (v * (0.77 - 0.19 * l)) as u8);
                }
            }
            pixels.extend(col);
            pixels.push(255);
        }
    }
    figleaf::Image::new([320, 180], pixels)
}

#[test]
fn controls_follow_filtered_jobs() {
    let mut v = View::default();
    for id in 1..=12 {
        let state = if id % 2 == 0 {
            State::Paused
        } else {
            State::Queued
        };
        v.jobs.push(job(id, state));
    }
    // Hovering a row reveals its buttons; elsewhere on it, a click selects.
    v.mouse = (590., 80.);
    v.draw(680., 320.);
    assert_eq!(v.hit(), Some(Hit::Control(1, Action::Pause)));
    v.mouse = (300., 80.);
    assert_eq!(v.hit(), Some(Hit::Inspect(1)));
    v.mouse = (300., 142.);
    assert_eq!(v.hit(), Some(Hit::Select(2)));
    v.filter = 2;
    v.mouse = (590., 80.);
    v.draw(680., 320.);
    assert_eq!(v.hit(), Some(Hit::Control(2, Action::Resume)));
    v.scroll(99);
    v.mouse = (650., 204.);
    v.draw(680., 320.);
    assert_eq!(v.hit(), Some(Hit::Control(12, Action::Cancel)));
    v.filter = 3;
    v.draw(680., 320.);
    assert_eq!(v.hit(), None);
}

#[test]
fn keys_follow_the_highlight() {
    let mut v = View::default();
    v.draw(680., 320.);
    v.step(1);
    assert_eq!((v.enter(), v.space(), v.delete()), (None, None, None));
    for (id, state) in [
        State::Running,
        State::Paused,
        State::Done,
        State::Failed,
        State::Queued,
    ]
    .into_iter()
    .enumerate()
    {
        v.jobs.push(job(id as u64, state));
    }
    v.draw(680., 320.);
    assert_eq!(v.enter(), Some(Hit::Control(0, Action::Pause)));
    assert_eq!(v.delete(), Some(Hit::Control(0, Action::Cancel)));
    v.step(2);
    assert_eq!((v.enter(), v.delete()), (Some(Hit::Reveal(2)), None));
    assert_eq!(v.space(), Some(Hit::Inspect(2)));
    // The highlight stops at the end and stays visible.
    v.step(9);
    v.draw(680., 320.);
    assert_eq!((v.cursor, v.offset), (Some(4), 2));
    // Details follow the highlight and Space closes them.
    v.selected = v.cursor;
    v.step(-1);
    v.draw(680., 320.);
    assert_eq!((v.selected, v.space()), (Some(3), Some(Hit::Close)));
    assert_eq!(v.enter(), Some(Hit::Control(3, Action::Retry)));
    // A filter that hides the highlighted job moves the highlight.
    v.selected = None;
    v.filter = 3;
    assert_eq!(v.enter(), None);
    v.offset = 0;
    v.draw(680., 320.);
    assert_eq!(v.enter(), Some(Hit::Reveal(2)));
}

#[cfg(test)]
fn job(id: u64, state: State) -> Snapshot {
    Snapshot {
        id,
        state,
        backend: yt_download::Backend::YtDlp,
        resolved_format: None,
        source_host: None,
        format: None,
        title: None,
        destination: "example.mkv".into(),
        error: None,
        progress: None,
        published: false,
    }
}
