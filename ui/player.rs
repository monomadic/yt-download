//! One windowless decoder for the visible download. Keep only its latest
//! frame, even while the UI is busy resizing or the window is occluded.
mod mpv;
use anyhow::Result;
use figleaf::Image;
use std::{
    ffi::CString,
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Default)]
pub struct Playback {
    pub frame: Option<Image>,
    pub position: f64,
    pub duration: f64,
    pub fps: f64,
    pub ready: bool,
    pub paused: bool,
    pub ended: bool,
    pub muted: bool,
}

/// Opening a preview should not start a decoder for each row we pass through.
/// Remember the attempt until the selection changes, even after an error.
#[derive(Default)]
pub struct Autoplay {
    visible: Option<u64>,
    due: Option<Instant>,
}

impl Autoplay {
    pub fn due(&mut self, visible: Option<u64>, now: Instant) -> bool {
        if visible != self.visible {
            self.visible = visible;
            self.due = visible.map(|_| now + Duration::from_millis(150));
        }
        self.due.take_if(|deadline| now >= *deadline).is_some()
    }

    pub fn cancel(&mut self, id: u64) {
        self.visible = Some(id);
        self.due = None;
    }
}

// Allow for decoder work, polling and other UI events between frames.
// A slow first read or unknown frame rate leaves playback up to the user.
fn smooth(fps: f64, startup: Duration, draw: Duration) -> bool {
    (1.0..=60.0).contains(&fps)
        && startup <= Duration::from_secs(1)
        && draw.as_secs_f64() * fps < 0.7
}

pub enum Control {
    Resume,
    Toggle,
    Seek(f64),
    Mute,
}

type Latest = Arc<Mutex<Option<Result<Playback>>>>;

pub struct Player {
    pub id: u64,
    pub path: PathBuf,
    pub state: Playback,
    commands: mpsc::Sender<Control>,
    latest: Latest,
    probe: Option<Instant>,
    click: Option<VideoClick>,
}

struct VideoClick {
    position: (f32, f32),
    deadline: Instant,
    toggle: bool,
}

impl Player {
    pub fn start(id: u64, path: PathBuf, automatic: bool) -> Self {
        let (commands, rx) = mpsc::channel();
        let latest = Latest::default();
        let player = Self {
            id,
            path: path.clone(),
            commands,
            latest: latest.clone(),
            state: Playback::default(),
            probe: automatic.then(Instant::now),
            click: None,
        };
        thread::spawn(move || {
            if let Err(e) = run(path, rx, &latest, automatic) {
                *latest.lock().unwrap() = Some(Err(e));
            }
        });
        player
    }

    pub fn probing(&self) -> bool {
        self.probe.is_some()
    }

    // A double-click must never send a pause, even for a single frame. Keep
    // the pending click with this decoder so it cannot affect another movie.
    pub fn click(&mut self, position: (f32, f32), deadline: Instant, toggle: bool) {
        self.click = Some(VideoClick {
            position,
            deadline,
            toggle,
        });
    }

    pub fn cancel_click(&mut self) {
        self.click = None;
    }

    pub fn double_click(&mut self, (x, y): (f32, f32), now: Instant) -> bool {
        self.click
            .take_if(|c| now <= c.deadline && (x - c.position.0).hypot(y - c.position.1) <= 5.)
            .is_some()
    }

    pub fn finish_click(&mut self, now: Instant) {
        if let Some(click) = self.click.take_if(|c| now >= c.deadline)
            && click.toggle
        {
            self.send(Control::Toggle);
        }
    }

    /// Called after the first real frame has gone through the window renderer.
    pub fn presented(&mut self, elapsed: Duration) {
        if self.state.ready
            && self.state.frame.is_some()
            && let Some(start) = self.probe.take()
            && smooth(self.state.fps, start.elapsed(), elapsed)
        {
            self.send(Control::Resume);
        }
    }

    pub fn send(&mut self, command: Control) {
        // A manual action always takes precedence over pending autoplay.
        self.click = None;
        self.probe = None;
        let _ = self.commands.send(command);
    }

    pub fn refresh(&mut self) -> Result<bool> {
        if let Some(update) = self.latest.lock().unwrap().take() {
            self.state = update?;
            return Ok(true);
        }
        Ok(false)
    }
}

fn run(path: PathBuf, rx: mpsc::Receiver<Control>, latest: &Latest, automatic: bool) -> Result<()> {
    let mut decoder = mpv::Decoder::open(&path, cfg!(test), automatic)?;
    let mut state = Playback::default();
    loop {
        if decoder.poll(&mut state)? {
            *latest.lock().unwrap() = Some(Ok(state.clone()));
        }
        let wait = if state.paused && state.ready { 50 } else { 6 };
        match rx.recv_timeout(Duration::from_millis(wait)) {
            Ok(Control::Resume) => decoder.command(&[c"set", c"pause", c"no"])?,
            Ok(Control::Toggle) if state.ended => {
                decoder.command(&[c"seek", c"0", c"absolute+exact"])?;
                decoder.command(&[c"set", c"pause", c"no"])?;
            }
            Ok(Control::Toggle) => decoder.command(&[c"cycle", c"pause"])?,
            Ok(Control::Mute) => decoder.command(&[c"cycle", c"mute"])?,
            Ok(Control::Seek(seconds)) => {
                let time = CString::new(seconds.to_string())?;
                decoder.command(&[c"seek", &time, c"absolute+exact"])?;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // Closing the pane, switching jobs or quitting drops the only sender.
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

#[test]
fn autoplay_needs_time_for_each_frame() {
    let ms = Duration::from_millis;
    assert!(smooth(24., ms(150), ms(10)));
    assert!(smooth(60., ms(200), ms(6)));
    assert!(!smooth(60., ms(200), ms(22)));
    assert!(!smooth(24., ms(1400), ms(4)));
    assert!(!smooth(0., ms(50), ms(2)));
    assert!(!smooth(f64::NAN, ms(50), ms(2)));
}

#[test]
fn autoplay_follows_only_settled_selections_once() {
    let mut auto = Autoplay::default();
    let at = Instant::now();
    let time = |ms| at + Duration::from_millis(ms);
    assert!(!auto.due(Some(1), time(0)));
    assert!(!auto.due(Some(2), time(100)));
    assert!(!auto.due(Some(2), time(200)));
    assert!(auto.due(Some(2), time(300)));
    assert!(!auto.due(Some(2), time(900)));
    assert!(!auto.due(None, time(950)));
    assert!(!auto.due(Some(2), time(1000)));
    assert!(auto.due(Some(2), time(1200)));
    assert!(!auto.due(Some(3), time(1300)));
    auto.cancel(3);
    assert!(!auto.due(Some(3), time(1600)));
}
