mod browser;
mod clock;
mod controller;
mod design;
mod gpu;
mod menu;
mod metadata;
mod player;
mod preview;
mod settings;
#[cfg(test)]
mod tests;
mod titlebar;
mod updates;
mod view;
use anyhow::Result;
use controller::{Last, Settle, Task, Update};
use gpu::Gpu;
use menu::Menus;
use objc2::rc::Retained;
use settings::{Preferences, Settings};
use std::{
    ffi::{OsStr, OsString},
    path::PathBuf,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};
use view::{Adding, Hit, View};
use winit::{
    application::ApplicationHandler,
    dpi::{LogicalPosition, LogicalSize},
    event::*,
    event_loop::*,
    platform::macos::{WindowAttributesExtMacOS, WindowExtMacOS},
    window::{Window, WindowId},
};
use yt_download::{Action, Manager, Snapshot, State};

/// The design's window sizes: the queue alone, then with the preview.
const QUEUE: [f32; 2] = [680., 640.];
const QUEUE_LEAST: [f32; 2] = [640., 360.];
const PREVIEW: [f32; 2] = [1040., 640.];
const PREVIEW_LEAST: [f32; 2] = [800., 480.];

fn logical([w, h]: [f32; 2]) -> LogicalSize<f32> {
    LogicalSize::new(w, h)
}
struct App {
    view: View,
    window: Option<Arc<Window>>,
    gpu: Option<Gpu>,
    tx: mpsc::Sender<Task>,
    rx: mpsc::Receiver<Update>,
    cmd: bool,
    ctrl: bool,
    pressed: Option<Hit>,
    /// Only set when the player itself put the window into simple fullscreen.
    saved_shadow: Option<bool>,
    /// The download whose log is being followed.
    watched: Option<u64>,
    /// The size to return to when the preview closes, if opening it grew the window.
    before: Option<LogicalSize<f32>>,
    /// Numbers each link being read, so a cancelled one's answers are ignored.
    reading: u64,
    preferences: Retained<Preferences>,
    menus: Retained<Menus>,
    /// What was chosen from the menus.
    chosen: mpsc::Receiver<Hit>,
}
impl App {
    fn send(&self, task: Task) {
        let _ = self.tx.send(task);
    }
    fn key(&mut self, event: &KeyEvent) {
        use winit::keyboard::{Key, NamedKey::*};
        if self.view.fullscreen {
            if !event.repeat && !self.cmd {
                match event.logical_key {
                    Key::Named(Escape) => self.toggle_fullscreen(),
                    Key::Named(Space) => {
                        if let Some(player) = &self.view.player {
                            self.view.transport(Hit::Playback(player.id));
                        }
                    }
                    _ => {}
                }
            }
            return;
        }
        let hit = if self.cmd {
            match event.logical_key.to_text() {
                _ if event.repeat => None,
                Some("v") => Some(Hit::Paste),
                Some("b") => Some(Hit::Setup),
                Some("r") => self.view.reveal(),
                _ => None,
            }
        } else {
            // Vim's keys, also with caps lock on.
            let letter = event.logical_key.to_text().map(str::to_ascii_lowercase);
            match (&event.logical_key, letter.as_deref()) {
                (Key::Named(ArrowUp), _) | (_, Some("k")) => return self.view.step(-1),
                (Key::Named(ArrowDown), _) | (_, Some("j")) => return self.view.step(1),
                _ if event.repeat => None,
                (_, Some("l")) => self.view.show_preview(),
                (_, Some("h")) => self.view.hide_preview(),
                (Key::Named(Escape), _) => self.view.escape(),
                (Key::Named(Enter), _) => self.view.enter(),
                (Key::Named(Space), _) => self.view.space(),
                (Key::Named(Backspace), _) => self.view.delete(),
                _ => None,
            }
        };
        if let Some(hit) = hit {
            self.action(hit)
        }
    }
    fn action(&mut self, hit: Hit) {
        self.view.message.clear();
        match hit {
            Hit::Select(id) => {
                self.view.select(id);
                self.show(true);
            }
            Hit::Toggle => self.show(!self.view.preview),
            // The open choice stays open. This link takes the defaults.
            Hit::Paste if self.view.adding.is_some() => {
                self.send(Task::Keep(self.view.folder.clone()));
            }
            Hit::Paste => {
                self.reading += 1;
                self.view.player = None;
                self.view.adding = Some(Adding::new(self.view.preview));
                self.show(true);
                self.send(Task::Read(self.reading, self.view.folder.clone()));
            }
            Hit::Defaults => {
                // Before the link is saved, `Update::Held` finds nobody waiting
                // and does this instead.
                if let Some(a) = &self.view.adding
                    && let Some(id) = a.id
                {
                    let choice = a.draft.clone().map(|d| {
                        let first = self.first_choice(&d);
                        (Box::new(d), first)
                    });
                    self.send(Task::Settle(Settle {
                        choice,
                        folder: Some(self.view.folder.clone()),
                        ..Settle::defaults(id)
                    }));
                }
                self.finish_adding();
            }
            Hit::Discard => {
                if let Some(id) = self.view.adding.as_ref().and_then(|a| a.id) {
                    self.send(Task::Control(id, Action::Cancel));
                    self.finish_adding();
                }
            }
            Hit::Choose(i) => {
                if let Some(a) = &mut self.view.adding {
                    a.choice = i;
                }
            }
            Hit::Download => {
                if let Some(a) = &self.view.adding
                    && let (Some(id), Some(draft)) = (a.id, a.draft.clone())
                {
                    let (choice, folder) = (a.choice, self.view.folder.clone());
                    if a.always
                        && let Some(option) = draft.options.get(choice)
                    {
                        self.preferences.set(Settings {
                            best_quality: false,
                            quality: Some(option.quality().into()),
                            ..self.preferences.settings()
                        });
                    }
                    self.view.last_format = draft.options.get(choice).map(|o| o.label.clone());
                    self.send(Task::Settle(Settle {
                        id,
                        choice: Some((Box::new(draft), choice)),
                        folder: Some(folder),
                        remember: true,
                    }));
                    self.finish_adding();
                }
            }
            Hit::Always => {
                if let Some(a) = &mut self.view.adding {
                    a.always = !a.always;
                }
            }
            Hit::Folder => self.send(Task::Folder(self.view.folder.clone())),
            Hit::Browsers => self.view.browsers = true,
            Hit::Details(log) => self.view.inspector.log = log,
            Hit::CopyMetadata => self.send(Task::Copy(self.view.inspector.copy())),
            Hit::Copy => self.send(Task::Copy(self.view.log_text())),
            Hit::Control(id, action) => {
                self.view.browsers = false;
                self.send(Task::Control(id, action));
            }
            Hit::Remove(id) => {
                self.send(Task::Remove(id));
                // Nothing is left to choose a format for.
                if self.view.adding.as_ref().is_some_and(|a| a.id == Some(id)) {
                    self.finish_adding();
                }
            }
            Hit::Clear => self.send(Task::Clear(self.view.finished())),
            Hit::Playback(_) | Hit::Mute(_) | Hit::Seek(_) => self.view.transport(hit),
            Hit::Open(id) => {
                self.view.autoplay.cancel(id);
                self.view.player = None;
                self.send(Task::Open(id));
            }
            Hit::Reveal(id) => self.send(Task::Reveal(id)),
            Hit::Bonbon(id) => self.send(Task::Bonbon(id)),
            Hit::History => {
                self.view.toggle_history();
                self.send(Task::History(self.view.history));
                self.menus.show_history(self.view.history);
            }
            Hit::Setup => self.send(Task::Setup),
            Hit::Dismiss => {}
        }
    }
    /// The format used when none is chosen. The best is listed first.
    fn first_choice(&self, draft: &preview::Draft) -> usize {
        let settings = self.preferences.settings();
        match settings.quality {
            _ if settings.best_quality => 0,
            Some(quality) => draft.closest(&quality),
            None => draft.preferred(self.view.last_format.as_deref()),
        }
    }
    fn finish_adding(&mut self) {
        self.reading += 1;
        if let Some(a) = self.view.adding.take() {
            self.show(a.preview);
        }
    }
    /// Show or hide the preview, growing the window for it and shrinking it back.
    fn show(&mut self, preview: bool) {
        if self.view.preview == preview {
            return;
        }
        self.view.preview = preview;
        if !preview {
            self.view.player = None;
        }
        let Some(w) = self.window.clone() else { return };
        let scale = w.scale_factor();
        let size = w.inner_size().to_logical::<f32>(scale);
        let least = if preview { PREVIEW_LEAST } else { QUEUE_LEAST };
        w.set_min_inner_size(Some(logical(least)));
        let next = if preview {
            if size.width >= PREVIEW[0] && size.height >= PREVIEW_LEAST[1] {
                return;
            }
            self.before = Some(size);
            LogicalSize::new(
                size.width.max(PREVIEW[0]),
                size.height.max(PREVIEW_LEAST[1]),
            )
        } else {
            let Some(before) = self.before.take() else {
                return;
            };
            before
        };
        let place = w.outer_position().map(|p| p.to_logical::<f32>(scale));
        let _ = w.request_inner_size(next);
        // Keep the top left corner, unless that would push the preview off the screen.
        if let Ok(mut place) = place {
            if let Some(m) = w.current_monitor() {
                let left = m.position().to_logical::<f32>(scale).x;
                let right = left + m.size().to_logical::<f32>(scale).width;
                place.x = place.x.min(right - next.width).max(left.min(place.x));
            }
            w.set_outer_position(LogicalPosition::new(place.x, place.y));
        }
    }
    fn redraw(&mut self, w: &Window) {
        let start = Instant::now();
        let size = w.inner_size().to_logical::<f32>(w.scale_factor());
        let gpu = self.gpu.as_mut().unwrap();
        let canvas = self
            .view
            .playback_frame(size.width, size.height, &mut gpu.text);
        if gpu.draw(&canvas, w)
            && let Some(p) = &mut self.view.player
        {
            p.presented(start.elapsed());
        }
    }

    fn toggle_fullscreen(&mut self) {
        let Some(w) = self.window.clone() else { return };
        let entering = !self.view.fullscreen;
        // Keep the current Space, renderer and decoder. In a native fullscreen
        // window only the contents change, leaving the user's Space intact.
        if entering && w.fullscreen().is_none() {
            let shadow = w.has_shadow();
            if !w.set_simple_fullscreen(true) {
                return;
            }
            self.saved_shadow = Some(shadow);
            w.set_has_shadow(false);
        } else if !entering && let Some(shadow) = self.saved_shadow {
            if !w.set_simple_fullscreen(false) {
                return;
            }
            w.set_has_shadow(shadow);
            self.saved_shadow = None;
            titlebar::centre_buttons(&w, view::HEADER);
        }
        self.pressed = None;
        self.view.set_fullscreen(entering);
        // Submit the existing frame at the new size in the same event.
        self.redraw(&w);
    }
    /// Take the controller's news. Returns whether there was any.
    fn receive(&mut self) -> bool {
        let mut any = false;
        while let Ok(hit) = self.chosen.try_recv() {
            any = true;
            self.action(hit);
        }
        while let Ok(update) = self.rx.try_recv() {
            any = true;
            let v = &mut self.view;
            match update {
                Update::Queue(jobs) => v.set_jobs(jobs),
                Update::Thumbnail(id, img) => {
                    v.covers.insert(id, img);
                }
                Update::Picture(id, img) => {
                    if v.cursor == Some(id) {
                        v.picture = Some((id, img));
                    }
                }
                Update::Size(id, n) => {
                    v.sizes.insert(id, n);
                }
                Update::Metadata(id, doc) => {
                    if v.cursor == Some(id) {
                        v.inspector.load(id, doc)
                    }
                }
                Update::Log(id, log) => v.log = Some((id, log)),
                Update::Message(m) => v.message = m,
                Update::Folder(folder) => v.folder = folder,
                Update::Held(n, id, host) => match &mut v.adding {
                    Some(a) if n == self.reading => {
                        (a.id, a.host) = (Some(id), host);
                        v.cursor = Some(id);
                    }
                    // Backed out already.
                    _ => self.send(Task::Settle(Settle::defaults(id))),
                },
                Update::Line(n, line) if n == self.reading => {
                    if let Some(a) = &mut v.adding {
                        a.log.push(line);
                    }
                }
                Update::Read(n, Ok(draft)) if n == self.reading => {
                    let decided = self.preferences.settings().decided();
                    let choice = self.first_choice(&draft);
                    let v = &mut self.view;
                    if let Some(a) = &mut v.adding {
                        a.choice = choice;
                        a.draft = Some(*draft);
                        // A folder that is gone has to be chosen again.
                        if decided && v.folder.is_dir() {
                            self.action(Hit::Download);
                        }
                    }
                }
                Update::Read(n, Err(e)) if n == self.reading => {
                    // Without an ID there was no link to save.
                    let saved = v.adding.as_ref().is_some_and(|a| a.id.is_some());
                    self.action(Hit::Defaults);
                    self.view.message = match saved {
                        true => {
                            format!(
                                "{}. The link is still in the queue.",
                                e.trim_end_matches('.')
                            )
                        }
                        false => e,
                    };
                }
                Update::Line(..) | Update::Read(..) => {}
            }
        }
        any
    }
    /// Follow the log of whichever download the preview shows.
    fn watch(&mut self) {
        let shown = self.view.cursor.filter(|_| self.view.preview);
        if shown != self.watched {
            self.watched = shown;
            self.send(Task::Watch(shown));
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
                    .with_transparent(true)
                    .with_inner_size(logical(QUEUE))
                    .with_min_inner_size(logical(QUEUE_LEAST)),
            )
            .unwrap(),
        );
        titlebar::centre_buttons(&w, view::HEADER);
        // winit made the menu while launching.
        self.preferences.add_to_menu();
        self.menus.add_to_menu();
        self.gpu = Some(Gpu::new(Some(w.clone())));
        self.window = Some(w)
    }
    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let news = self.receive();
        if news {
            self.view.invalidate_layout();
        }
        self.view.follow_preview(Instant::now());
        let playback_changed = self.view.refresh_player();
        if self.view.fullscreen && self.view.player.is_none() {
            self.toggle_fullscreen();
        }
        self.watch();
        self.view.now = clock::now();
        if (news || playback_changed)
            && let Some(w) = &self.window
        {
            w.request_redraw()
        }
        let delay = match &self.view.player {
            Some(p) if !p.state.paused => 8,
            Some(_) => 50,
            None => 150,
        };
        el.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + Duration::from_millis(delay),
        ));
    }
    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, e: WindowEvent) {
        let w = self.window.as_ref().unwrap().clone();
        let scale = w.scale_factor();
        match e {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::RedrawRequested => {
                self.redraw(&w);
                return;
            }
            WindowEvent::CursorMoved { position, .. } => {
                let old = self.view.hit();
                let old_y = self.view.mouse.1;
                self.view.mouse = position.to_logical::<f32>(scale).into();
                if old == self.view.hit() && !self.view.scrubbing {
                    if !self.view.fullscreen {
                        return;
                    }
                    // Moving across the picture doesn't need another GPU frame.
                    let top = w.inner_size().to_logical::<f32>(scale).height
                        - view::FULLSCREEN_CONTROLS_ZONE;
                    if (old_y >= top) == (self.view.mouse.1 >= top) {
                        return;
                    }
                }
            }
            WindowEvent::CursorLeft { .. } => self.view.mouse = (-1., -1.),
            WindowEvent::MouseInput {
                button,
                state: ElementState::Pressed,
                ..
            } if button == MouseButton::Right || (button == MouseButton::Left && self.ctrl) => {
                if let Some(job) = self.view.entry() {
                    self.menus.open(job);
                }
                return;
            }
            WindowEvent::MouseInput {
                button: MouseButton::Left,
                state,
                ..
            } => {
                if state.is_pressed() {
                    if self.view.video_double_click(Instant::now()) {
                        self.toggle_fullscreen();
                        return;
                    }
                    self.pressed = self.view.hit();
                    self.view.scrubbing = matches!(self.pressed, Some(Hit::Seek(_)));
                    if self.pressed.is_none() && self.view.mouse.1 < view::HEADER {
                        let _ = w.drag_window();
                    }
                } else if let Some(hit) = self.pressed.take() {
                    if self.view.scrubbing || self.view.hit() == Some(hit) {
                        if let Hit::Playback(id) = hit {
                            // SAFETY: read AppKit's mouse preference on the event thread.
                            let interval = unsafe { objc2_app_kit::NSEvent::doubleClickInterval() };
                            self.view.video_click(
                                id,
                                Instant::now() + Duration::from_secs_f64(interval),
                            );
                        } else {
                            self.action(hit)
                        }
                    }
                    self.view.scrubbing = false;
                }
            }
            WindowEvent::MouseWheel { delta, .. } => self.view.scroll(match delta {
                MouseScrollDelta::LineDelta(_, y) => -y * 32.,
                MouseScrollDelta::PixelDelta(p) => -(p.y / scale) as f32,
            }),
            WindowEvent::ModifiersChanged(m) => {
                self.cmd = m.state().super_key();
                self.ctrl = m.state().control_key();
            }
            WindowEvent::KeyboardInput { event, .. } if event.state.is_pressed() => {
                self.key(&event)
            }
            // AppKit puts the buttons back when it lays the title bar out.
            WindowEvent::Resized(_) if !self.view.fullscreen => {
                titlebar::centre_buttons(&w, view::HEADER)
            }
            WindowEvent::Resized(_) => {}
            _ => return,
        }
        self.view.invalidate_layout();
        w.request_redraw();
    }
}
/// PATH with the places yt-dlp is installed. Finder and browsers
/// start programs without them, and macOS does not always apply the bundle's own.
fn tool_path(path: &OsStr, home: Option<PathBuf>) -> OsString {
    let had: Vec<PathBuf> = std::env::split_paths(path).collect();
    let mut dirs: Vec<PathBuf> = home
        .map(|h| h.join(".local/bin"))
        .into_iter()
        .chain(["/opt/homebrew/bin".into(), "/usr/local/bin".into()])
        .filter(|d| !had.contains(d))
        .collect();
    dirs.extend(had);
    std::env::join_paths(dirs).unwrap_or_else(|_| path.into())
}
fn main() -> Result<()> {
    updates::UPDATES.run_if_requested();
    let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into());
    // SAFETY: nothing else is running yet.
    unsafe { std::env::set_var("PATH", tool_path(&path, browser::home().ok())) };
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--native-host") => return browser::serve(args.next()),
        Some("--drain") => return Manager::open_default()?.run(2),
        Some("--setup-browser") => {
            println!("{}", browser::install(&browser::home()?)?.display());
            return Ok(());
        }
        Some(s) if s.starts_with("--capture=") => {
            return capture(std::path::Path::new(&s[10..]));
        }
        _ => {}
    }
    let manager = Manager::open_default()?;
    let last = Last::load(&manager);
    let settings = Settings::load(&manager);
    let mut view = View::default();
    view.now = clock::now();
    view.last_format = last.format;
    view.folder = match last.folder.filter(|f| f.is_dir()) {
        Some(folder) => folder,
        None => browser::home()?.join("Downloads"),
    };
    let (tx, tasks) = mpsc::channel();
    let (updates, rx) = mpsc::channel();
    thread::spawn(move || controller::control(manager, tasks, updates));
    let preferences = Preferences::new(settings, tx.clone());
    let (choices, chosen) = mpsc::channel();
    let events = EventLoop::new()?;
    updates::UPDATES.add_to_dock_menu();
    events.run_app(&mut App {
        view,
        window: None,
        gpu: None,
        tx,
        rx,
        cmd: false,
        ctrl: false,
        pressed: None,
        saved_shadow: None,
        watched: None,
        before: None,
        reading: 0,
        preferences,
        menus: Menus::new(choices),
        chosen,
    })?;
    Ok(())
}
/// Draw the design's screens offscreen with made-up downloads. Touches neither
/// the clipboard nor the real queue.
fn capture(dir: &std::path::Path) -> Result<()> {
    use yt_download::{LogLine, Progress};
    // SAFETY: nothing else is running yet.
    unsafe { std::env::set_var("TZ", "UTC") };
    std::fs::create_dir_all(dir)?;
    let now = 1_793_698_761; // 3 November 2026, 9:39:21
    let small = [320, 180];
    let jobs = |view: &mut View| {
        view.now = now;
        view.folder = browser::home().unwrap().join("Movies/Downloads");
        for (id, title, state, host, size, codec) in [
            (
                6,
                "Building a tiny studio in the woods",
                State::Running,
                "youtube.com",
                1080,
                "avc1",
            ),
            (
                7,
                "The art of slow travel",
                State::Running,
                "youtube.com",
                1080,
                "avc1",
            ),
            (
                8,
                "Field recordings, session four",
                State::Queued,
                "youtube.com",
                1080,
                "avc1",
            ),
            (
                5,
                "A night on the Bergen line",
                State::Failed,
                "vimeo.com",
                1080,
                "avc1",
            ),
            (
                4,
                "Notes on designing small tools",
                State::Done,
                "youtube.com",
                1080,
                "avc1",
            ),
            (
                3,
                "Morning light over the harbour",
                State::Done,
                "vimeo.com",
                2160,
                "vp9",
            ),
        ] {
            view.covers.insert(id, fixture(id as usize % 5, small));
            view.jobs.push(Snapshot {
                id,
                backend: yt_download::Backend::YtDlp,
                resolved_format: Some(format!("{}x{size} · {codec} · aac", size * 16 / 9)),
                source_host: Some(host.into()),
                format: None,
                title: Some(title.into()),
                destination: view.folder.join(format!("{title}.mkv")),
                state,
                error: (state == State::Failed)
                    .then(|| "Site requires sign-in. Refresh Cookie Jar.".into()),
                published: state == State::Done,
                progress: (state == State::Running).then_some(Progress {
                    bytes: if id == 6 { 412_000_000 } else { 310_000_000 },
                    total: Some(if id == 6 { 606_000_000 } else { 912_000_000 }),
                    bytes_per_second: Some(if id == 6 { 8_400_000. } else { 10_200_000. }),
                    eta_seconds: Some(if id == 6 { 120 } else { 360 }),
                }),
                duration: Some(400.),
                uploaded: Some("20261012".into()),
                held: false,
                cleared: false,
                finished: match id {
                    4 => Some(now + 160),
                    3 => Some(now - 86400),
                    _ => None,
                },
            });
        }
        view.sizes.extend([(4, 606_000_000), (3, 1_200_000_000)]);
        view.cursor = Some(6);
    };
    let log = |lines: &[&str]| -> Vec<LogLine> {
        let count = lines.len() as u64;
        let line = |(i, text): (usize, &&str)| LogLine {
            at: now - 7 * (count - i as u64),
            text: (*text).into(),
        };
        lines.iter().enumerate().map(line).collect()
    };
    let start = [
        "[youtube] Reading the link",
        "[youtube] Downloading webpage",
        "[youtube] Downloading player details",
        "Read video metadata",
        "Downloading stream 1 of 2",
    ];
    let mut gpu = Gpu::new(None);
    let mut shot = |view: &mut View, size: [f32; 2], name: &str| {
        let canvas = view.draw(size[0], size[1], &mut gpu.text);
        gpu.capture(&canvas, size, &dir.join(format!("{name}.png")));
    };
    let mut view = View::default();
    shot(&mut view, PREVIEW_LEAST, "8-empty");
    jobs(&mut view);
    shot(&mut view, QUEUE, "1-queue");
    view.message = "Copy one video link first, then add it.".into();
    shot(&mut view, QUEUE_LEAST, "10-smallest-queue");
    view.message.clear();
    for (i, id, state) in [(4, 2, State::Cancelled), (5, 1, State::Archived)] {
        let job = Snapshot {
            id,
            state,
            finished: None,
            ..view.jobs[i].clone()
        };
        view.covers.insert(id, fixture(id as usize, small));
        view.jobs.push(job);
    }
    shot(&mut view, QUEUE, "15-finished-list");
    let mut past = View::default();
    jobs(&mut past);
    let mut entries = view.jobs.clone();
    for j in &mut entries {
        j.cleared = j.id <= 3;
    }
    past.covers = view.covers.clone();
    past.set_jobs(entries);
    shot(&mut past, QUEUE, "19-cleared");
    past.toggle_history();
    past.covers = view.covers.clone();
    shot(&mut past, QUEUE, "20-history");
    past.preview = true;
    shot(&mut past, PREVIEW_LEAST, "21-history-smallest");
    let (choices, chosen) = mpsc::channel();
    let menus = Menus::new(choices);
    let [going, done] = [&view.jobs[0], &view.jobs[4]];
    anyhow::ensure!(menus.choose_all(done, true) == ["Delete", "Reveal", "BonBon"]);
    anyhow::ensure!(menus.choose_all(done, false) == ["Delete", "Reveal"]);
    anyhow::ensure!(menus.choose_all(going, true) == ["Delete"]);
    let (a, b) = (done.id, going.id);
    anyhow::ensure!(
        chosen.try_iter().collect::<Vec<_>>()
            == [
                Hit::Remove(a),
                Hit::Reveal(a),
                Hit::Bonbon(a),
                Hit::Remove(a),
                Hit::Reveal(a),
                Hit::Remove(b),
            ]
    );
    view.preview = true;
    shot(&mut view, PREVIEW_LEAST, "16-finished-list-smallest");
    view.jobs.truncate(6);
    view.picture = Some((6, fixture(1, [1280, 720])));
    view.log = Some((6, log(&start)));
    view.inspector.load(6,Some(serde_json::json!({
        "channel":"North Woods Workshop","upload_date":"20260918",
        "description":"Building a small recording studio from the ground up, from the first timber frame to the acoustic treatment inside.",
        "tags":["woodworking","studio","acoustics"], "view_count":228710,
        "title":"Building a tiny studio in the woods","duration":400,
        "chapters":[{"title":"Laying foundations","start_time":0},{"title":"Framing","start_time":78}],
        "formats":[{"format_id":"137","resolution":"1920x1080","vcodec":"avc1.640028"}]
    })));
    shot(&mut view, PREVIEW, "2-downloading");
    view.inspector.scroll(200.);
    shot(&mut view, PREVIEW, "17-metadata-scroll");
    view.inspector.scroll(-200.);
    view.inspector.log = true;
    shot(&mut view, PREVIEW, "18-download-log");
    view.inspector.log = false;
    shot(&mut view, PREVIEW_LEAST, "9-smallest");
    shot(&mut view, [1440., 860.], "11-large");
    view.jobs[0].state = State::Paused;
    shot(&mut view, PREVIEW, "12-paused");
    view.jobs[0].state = State::Running;
    view.select(8);
    shot(&mut view, PREVIEW, "3-waiting");
    view.select(4);
    let mut done = start.to_vec();
    done.extend([
        "Downloading stream 2 of 2",
        "Writing Matroska with Frontload",
        "Saved in ~/Movies/Downloads",
    ]);
    view.log = Some((4, log(&done)));
    shot(&mut view, PREVIEW, "4-finished");
    shot(&mut view, [1047., 780.], "4-finished-tall");
    view.select(5);
    view.log = Some((
        5,
        log(&[
            "[vimeo] Reading the link",
            "[vimeo] Downloading webpage",
            "ERROR: [vimeo] This video is only available to signed-in viewers",
            "Stopped. Site requires sign-in.",
        ]),
    ));
    shot(&mut view, PREVIEW, "5-failed");
    view.browsers = true;
    shot(&mut view, PREVIEW_LEAST, "13-other-browsers");
    let mut adding = Adding::new(true);
    adding.id = Some(9);
    adding.host = "youtube.com".into();
    adding.log = log(&start[..3]);
    view.adding = Some(adding);
    shot(&mut view, PREVIEW, "6-reading");
    let mut draft = preview::Draft::from_info(yt_download::Inspection {
        metadata: serde_json::json!({"title":"A week in the high cabin","duration":724}),
        formats: serde_json::json!([
 {"format_id":"140","vcodec":"none","acodec":"aac","filesize":6_000_000},
 {"format_id":"135","height":480,"vcodec":"avc1","acodec":"none","filesize":160_000_000},
 {"format_id":"136","height":720,"vcodec":"avc1","acodec":"none","filesize":304_000_000},
 {"format_id":"137","height":1080,"vcodec":"avc1","acodec":"none","filesize":600_000_000},
 {"format_id":"313","height":2160,"vcodec":"vp9","acodec":"none","filesize":2_100_000_000u64}]),
    });
    draft.picture = Some(fixture(4, [1280, 720]));
    if let Some(a) = &mut view.adding {
        a.choice = draft.preferred(Some("1080p"));
        a.draft = Some(draft);
    }
    shot(&mut view, PREVIEW, "7-ready");
    if let Some(a) = &mut view.adding {
        a.always = true;
    }
    shot(&mut view, PREVIEW_LEAST, "14-ready-smallest");
    if let Some(Adding { draft: Some(d), .. }) = &mut view.adding {
        d.picture = Some(fixture(4, [406, 720]));
    }
    shot(&mut view, PREVIEW, "17-ready-tall");
    let (tx, tasks) = mpsc::channel();
    let preferences = Preferences::new(Settings::default(), tx);
    let some = Settings {
        quality: Some("1080p".into()),
        ..Settings::default()
    };
    preferences.set(some);
    std::fs::write(dir.join("18-settings.png"), preferences.capture())?;
    // Each checkbox was clicked once, and the first turned the second off.
    let clicked = preferences.settings();
    anyhow::ensure!(
        clicked.best_quality
            && clicked.quality.is_none()
            && !clicked.start
            && tasks.try_iter().count() == 3
    );
    Ok(())
}

// Synthetic landscape artwork for offscreen fixtures only.
fn fixture(index: usize, [w, h]: [u32; 2]) -> figleaf::Image {
    let mut pixels = vec![];
    let sky = [
        [68., 105., 170.],
        [193., 88., 82.],
        [48., 144., 150.],
        [96., 84., 150.],
        [175., 110., 165.],
    ][index];
    for y in 0..h {
        for x in 0..w {
            let to = 320. / w as f32;
            let (a, b) = (x as f32 * to, y as f32 * to);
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
    figleaf::Image::new([w, h], pixels)
}
