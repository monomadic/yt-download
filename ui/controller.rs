//! Everything that may block: the queue, yt-dlp, the disk and other programs.
use crate::{
    browser,
    preview::{self, Draft},
    settings::Settings,
};
use anyhow::{Context, Result, ensure};
use figleaf::Image;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use yt_download::{Action, Download, LogLine, Manager, Snapshot, State};

pub enum Task {
    /// Follow this download's log and load its picture.
    Watch(Option<u64>),
    /// Read the link on the clipboard. The number marks its answers.
    Read(u64),
    /// Queue a link with one of its formats, saved in a folder.
    Add(Box<Draft>, usize, PathBuf),
    Folder(PathBuf),
    Control(u64, Action),
    Remove(u64),
    /// Remove these, except any that have started again.
    Clear(Vec<u64>),
    Open(u64),
    Reveal(u64),
    Copy(String),
    Settings(Settings),
    Setup,
}
pub enum Update {
    Queue(Vec<Snapshot>),
    Thumbnail(u64, Image),
    Picture(u64, Image),
    Size(u64, u64),
    Log(u64, Vec<LogLine>),
    Message(String),
    Added(u64),
    Folder(PathBuf),
    /// Answers to `Task::Read`, by its number.
    Host(u64, String),
    Line(u64, LogLine),
    Read(u64, Result<Box<Draft>, String>),
}

/// The folder and format used last, kept beside the queue.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Last {
    pub folder: Option<PathBuf>,
    pub format: Option<String>,
}
impl Last {
    fn path(manager: &Manager) -> PathBuf {
        manager.artwork_dir().with_file_name("last.json")
    }
    pub fn load(manager: &Manager) -> Self {
        std::fs::read(Self::path(manager))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
    fn save(&self, manager: &Manager) -> Result<()> {
        Ok(std::fs::write(
            Self::path(manager),
            serde_json::to_vec(self)?,
        )?)
    }
}

/// A free .mkv path named after the video.
fn destination(folder: &Path, title: &str, taken: &HashSet<PathBuf>) -> PathBuf {
    let mut name: String = title
        .chars()
        .map(|c| {
            if c.is_control() || "/:\\".contains(c) {
                '-'
            } else {
                c
            }
        })
        .take(100)
        .collect();
    name = name.trim().trim_start_matches('.').trim().into();
    if name.is_empty() {
        name = "Video".into();
    }
    (1..)
        .map(|n| match n {
            1 => folder.join(format!("{name}.mkv")),
            n => folder.join(format!("{name} {n}.mkv")),
        })
        .find(|p| !p.exists() && !taken.contains(p))
        .unwrap()
}
fn add(manager: &Manager, draft: &Draft, index: usize, folder: &Path) -> Result<u64> {
    let choice = draft.options.get(index).context("Choose a format")?;
    let folder = folder
        .canonicalize()
        .context("That folder is not there any more. Choose another one.")?;
    let taken = manager
        .snapshot()?
        .into_iter()
        .map(|j| j.destination)
        .collect();
    let mut request = Download::new(&draft.url, destination(&folder, &draft.title, &taken));
    request.format = choice.selector.clone();
    request.paused = !Settings::load(manager).start;
    let id = manager.enqueue(request)?;
    if let (Some(small), Some(large)) = (&draft.thumbnail, &draft.picture) {
        let _ = preview::save(manager, id, small, large);
    }
    let last = Last {
        folder: Some(folder),
        format: Some(choice.label.clone()),
    };
    let _ = last.save(manager);
    Ok(id)
}
fn read(number: u64, tx: &mpsc::Sender<Update>) -> Result<Draft> {
    let url = preview::clipboard()?;
    let host = url::Url::parse(&url)?.host_str().unwrap_or("").to_owned();
    let _ = tx.send(Update::Host(number, host));
    Draft::read(url, &mut |line| {
        let _ = tx.send(Update::Line(number, line));
    })
}
fn choose_folder(current: &Path) -> Result<Option<PathBuf>> {
    let script = r#"on run argv
POSIX path of (choose folder with prompt "Save downloads in" default location (POSIX file (item 1 of argv)))
end run"#;
    let output = Command::new("osascript")
        .args(["-e", script])
        .arg(current)
        .output()?;
    if output.status.success() {
        let path = String::from_utf8(output.stdout)?;
        return Ok(Some(path.trim_end().trim_end_matches('/').into()));
    }
    ensure!(
        String::from_utf8_lossy(&output.stderr).contains("-128"),
        "Could not open the folder dialog"
    );
    Ok(None)
}
fn clear(manager: &Manager, ids: &[u64]) -> Result<()> {
    let over = |s| matches!(s, State::Done | State::Cancelled | State::Archived);
    for job in manager.snapshot()? {
        if ids.contains(&job.id) && over(job.state) {
            manager.remove(job.id)?;
        }
    }
    Ok(())
}
/// The saved movie of a finished download.
fn movie(manager: &Manager, id: u64) -> Result<PathBuf> {
    let job = manager.snapshot()?.into_iter().find(|j| j.id == id);
    let path = job
        .filter(|j| j.state == State::Done)
        .context("This download has not finished")?
        .destination;
    ensure!(path.is_file(), "The movie has been moved or deleted.");
    Ok(path)
}
fn open(args: &[&std::ffi::OsStr]) -> Result<()> {
    ensure!(
        Command::new("open").args(args).status()?.success(),
        "macOS could not open the movie"
    );
    Ok(())
}
fn copy(text: &str) -> Result<()> {
    use std::io::Write;
    let mut child = Command::new("pbcopy").stdin(Stdio::piped()).spawn()?;
    let mut input = child.stdin.take().context("no input")?;
    input.write_all(text.as_bytes())?;
    drop(input);
    child.wait()?;
    Ok(())
}

struct Controller {
    manager: Manager,
    tx: mpsc::Sender<Update>,
    runner: Option<thread::JoinHandle<Result<()>>>,
    /// When the queue was last started, so a queue that another program is
    /// running is only retried now and then.
    started: Option<Instant>,
    watched: Option<u64>,
}
impl Controller {
    fn send(&self, update: Update) {
        let _ = self.tx.send(update);
    }
    fn perform(&mut self, task: Task) -> Result<()> {
        let (manager, tx) = (self.manager.clone(), self.tx.clone());
        match task {
            Task::Watch(id) => {
                self.watched = id;
                if let Some(id) = id {
                    thread::spawn(move || {
                        if let Some(p) = preview::picture(&manager, id) {
                            let _ = tx.send(Update::Picture(id, p));
                        }
                    });
                }
            }
            Task::Read(number) => {
                thread::spawn(move || {
                    let draft = read(number, &tx).map(Box::new).map_err(|e| e.to_string());
                    let _ = tx.send(Update::Read(number, draft));
                });
            }
            Task::Add(draft, index, folder) => {
                let id = add(&manager, &draft, index, &folder)?;
                self.started = None;
                self.send(Update::Added(id));
            }
            Task::Folder(current) => {
                thread::spawn(move || {
                    let _ = tx.send(match choose_folder(&current) {
                        Ok(Some(folder)) => Update::Folder(folder),
                        Ok(None) => return,
                        Err(e) => Update::Message(e.to_string()),
                    });
                });
            }
            Task::Control(id, action) => {
                manager.control(id, action)?;
                self.started = None;
            }
            Task::Remove(id) => manager.remove(id)?,
            Task::Clear(ids) => clear(&manager, &ids)?,
            Task::Open(id) => open(&[movie(&manager, id)?.as_os_str()])?,
            Task::Reveal(id) => open(&["-R".as_ref(), movie(&manager, id)?.as_os_str()])?,
            Task::Copy(text) => copy(&text)?,
            Task::Settings(settings) => settings.save(&manager)?,
            Task::Setup => {
                let path = browser::install(&browser::home()?)?;
                Command::new("open").arg(path).status()?;
                self.send(Update::Message(
                    "In your browser, open Extensions, turn on Developer mode, choose Load unpacked, then pick the folder that just opened.".into(),
                ));
            }
        }
        Ok(())
    }
    /// Downloads start on their own: whenever something is waiting, run the queue.
    fn run_queue(&mut self, jobs: &[Snapshot]) {
        if self.runner.as_ref().is_some_and(|t| t.is_finished()) {
            // Failures show on their own rows. Another program may hold the queue.
            let _ = self.runner.take().unwrap().join();
        }
        let waiting = jobs
            .iter()
            .any(|j| matches!(j.state, State::Queued | State::Running | State::Recording));
        let rested = self
            .started
            .is_none_or(|t| t.elapsed() > Duration::from_secs(5));
        if self.runner.is_none() && waiting && rested {
            self.runner = Some(self.manager.spawn(2));
            self.started = Some(Instant::now());
        }
    }
}
/// Make artwork for finished movies that came without any, one at a time.
fn artist(manager: Manager, rx: mpsc::Receiver<Snapshot>, tx: mpsc::Sender<Update>) {
    for job in rx {
        if preview::from_movie(&manager, job.id, &job.destination, job.duration)
            && let Some(small) = preview::thumbnail(&manager, job.id)
        {
            let _ = tx.send(Update::Thumbnail(job.id, small));
            if let Some(large) = preview::picture(&manager, job.id) {
                let _ = tx.send(Update::Picture(job.id, large));
            }
        }
    }
}
pub fn control(manager: Manager, rx: mpsc::Receiver<Task>, tx: mpsc::Sender<Update>) {
    let (movies, orders) = mpsc::channel();
    let (m, t) = (manager.clone(), tx.clone());
    thread::spawn(move || artist(m, orders, t));
    let mut c = Controller {
        manager,
        tx,
        runner: None,
        started: None,
        watched: None,
    };
    let mut known = HashSet::new();
    let mut finished = HashSet::new();
    let mut previous = None;
    let mut logs: HashMap<u64, usize> = HashMap::new();
    let mut trouble = String::new();
    loop {
        match rx.recv_timeout(Duration::from_millis(300)) {
            Ok(task) => {
                if let Task::Watch(_) = task {
                    logs.clear();
                }
                if let Err(e) = c.perform(task) {
                    c.send(Update::Message(e.to_string()));
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(_) => {}
        }
        let jobs = match c.manager.snapshot() {
            Ok(jobs) => jobs,
            Err(e) => {
                let e = e.to_string();
                if e != trouble {
                    c.send(Update::Message(e.clone()));
                    trouble = e;
                }
                continue;
            }
        };
        c.run_queue(&jobs);
        for j in &jobs {
            let has = known.contains(&j.id);
            if !has && let Some(img) = preview::thumbnail(&c.manager, j.id) {
                known.insert(j.id);
                c.send(Update::Thumbnail(j.id, img));
            }
            if j.state == State::Done
                && finished.insert(j.id)
                && let Ok(meta) = j.destination.metadata()
            {
                c.send(Update::Size(j.id, meta.len()));
                if !known.contains(&j.id) {
                    let _ = movies.send(j.clone());
                }
            }
        }
        // A removed download's number may be used again.
        known.retain(|id| jobs.iter().any(|j| j.id == *id));
        finished.retain(|id| jobs.iter().any(|j| j.id == *id));
        if let Some(id) = c.watched
            && let Ok(log) = c.manager.log(id)
            && logs.insert(id, log.len()) != Some(log.len())
        {
            c.send(Update::Log(id, log));
        }
        if previous.as_ref() != Some(&jobs) {
            if c.tx.send(Update::Queue(jobs.clone())).is_err() {
                break;
            }
            previous = Some(jobs)
        }
    }
}

#[test]
fn clearing_spares_what_is_still_going() {
    let dir = tempfile::tempdir().unwrap();
    let manager = Manager::open(dir.path()).unwrap();
    let add = |name: &str| {
        let to = dir.path().join(name);
        manager
            .enqueue(Download::new("https://example.org/watch", to))
            .unwrap()
    };
    let (gone, again, unlisted) = (add("1.mkv"), add("2.mkv"), add("3.mkv"));
    for id in [gone, unlisted] {
        manager.control(id, Action::Cancel).unwrap();
    }
    // `again` was listed when Clear was clicked, but is waiting by now.
    clear(&manager, &[gone, again]).unwrap();
    let left: Vec<_> = manager.snapshot().unwrap().iter().map(|j| j.id).collect();
    assert_eq!(left, [again, unlisted]);
    // A second click finds nothing and says nothing.
    clear(&manager, &[gone]).unwrap();
}
#[test]
fn names_are_safe_and_free() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let mut taken = HashSet::new();
    let next = |title: &str, taken: &HashSet<PathBuf>| destination(dir.path(), title, taken);
    assert_eq!(next("AC/DC: live", &taken), at("AC-DC- live.mkv"));
    assert_eq!(next(" ../x", &taken), at("-x.mkv"));
    assert_eq!(next("..", &taken), at("Video.mkv"));
    std::fs::write(at("One.mkv"), "").unwrap();
    taken.insert(at("One 2.mkv"));
    assert_eq!(next("One", &taken), at("One 3.mkv"));
}
