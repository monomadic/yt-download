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
    time::Duration,
};

#[derive(Clone, Default)]
pub struct Playback {
    pub frame: Option<Image>,
    pub position: f64,
    pub duration: f64,
    pub ready: bool,
    pub paused: bool,
    pub ended: bool,
    pub muted: bool,
}

pub enum Control {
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
}

impl Player {
    pub fn start(id: u64, path: PathBuf) -> Self {
        let (commands, rx) = mpsc::channel();
        let latest = Latest::default();
        let player = Self {
            id,
            path: path.clone(),
            commands,
            latest: latest.clone(),
            state: Playback::default(),
        };
        thread::spawn(move || {
            if let Err(e) = run(path, rx, &latest) {
                *latest.lock().unwrap() = Some(Err(e));
            }
        });
        player
    }

    pub fn send(&self, command: Control) {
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

fn run(path: PathBuf, rx: mpsc::Receiver<Control>, latest: &Latest) -> Result<()> {
    let mut decoder = mpv::Decoder::open(&path, cfg!(test))?;
    let mut state = Playback::default();
    loop {
        if decoder.poll(&mut state)? {
            *latest.lock().unwrap() = Some(Ok(state.clone()));
        }
        let wait = if state.paused { 80 } else { 8 };
        match rx.recv_timeout(Duration::from_millis(wait)) {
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
