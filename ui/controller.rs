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
use yt_download::{Action, LogLine, Manager, Snapshot, State};

pub enum Task {
    /// Follow this download's log and load its picture.
    Watch(Option<u64>),
    /// Save the link on the clipboard in the queue, then read it. The number
    /// marks its answers.
    Read(u64, PathBuf),
    /// Save the link on the clipboard and download it with the defaults.
    Keep(PathBuf),
    /// Let a saved link go ahead.
    Settle(Settle),
    Folder(PathBuf),
    Control(u64, Action),
    /// Delete a download's entry, cancelling it first if it is not over.
    Remove(u64),
    /// Hide these, except any that have started again.
    Clear(Vec<u64>),
    Open(u64),
    Reveal(u64),
    /// Reveal in Bonbon.
    Bonbon(u64),
    /// Whether cleared downloads are listed, and so need their artwork.
    History(bool),
    Copy(String),
    Settings(Settings),
    Setup,
}
pub struct Settle {
    pub id: u64,
    /// One of the formats that were read, or None for the default.
    pub choice: Option<(Box<Draft>, usize)>,
    pub folder: Option<PathBuf>,
    /// The person chose this, so offer it first next time.
    pub remember: bool,
}
pub enum Update {
    Queue(Vec<Snapshot>),
    Thumbnail(u64, Image),
    Picture(u64, Image),
    Size(u64, u64),
    Log(u64, Vec<LogLine>),
    Metadata(u64, Option<serde_json::Value>),
    Message(String),
    Folder(PathBuf),
    /// Answers to `Task::Read`, by its number. First the saved download and its site.
    Held(u64, u64, String),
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

impl Settle {
    pub fn defaults(id: u64) -> Self {
        Self {
            id,
            choice: None,
            folder: None,
            remember: false,
        }
    }
}
/// Save the link on the clipboard. From here on only the person can lose it.
fn hold(manager: &Manager, folder: &Path) -> Result<(u64, String)> {
    let url = preview::clipboard()?;
    if folder.is_dir()
        && let Ok(id) = manager.hold(&url, folder)
    {
        return Ok((id, url));
    }
    // The usual folder may be on a drive that is not there.
    let folder = browser::home()?.join("Downloads");
    std::fs::create_dir_all(&folder)?;
    Ok((manager.hold(&url, &folder)?, url))
}
/// The format to use when nobody chose one, before the formats are known: no
/// larger than the one always wanted, or else the one used last time.
pub fn default_format(settings: &Settings, last: Option<&str>) -> Option<String> {
    let wanted = settings.quality.as_deref().or(last);
    let size = wanted
        .filter(|_| !settings.best_quality)?
        .split(' ')
        .next()?;
    if size == "Audio" {
        return Some("ba/b".into());
    }
    let n: u32 = size.strip_suffix('p')?.parse().ok()?;
    Some(format!("bv*[height<={n}]+ba/b[height<={n}]/bv*+ba/b"))
}
fn settle(manager: &Manager, s: &Settle) -> Result<()> {
    let settings = Settings::load(manager);
    let choice = s
        .choice
        .as_ref()
        .and_then(|(d, i)| Some((d, d.options.get(*i)?)));
    let format = match choice {
        Some((_, option)) => option.selector.clone(),
        None => default_format(&settings, Last::load(manager).format.as_deref()),
    };
    let title = choice.map(|(d, _)| d.title.as_str());
    let go = |folder| manager.settle(s.id, format.clone(), title, folder, settings.start);
    let moved = go(s.folder.as_deref());
    if let Err(e) = &moved {
        // Never let a missing folder stop it. It stays where it was first put.
        go(None).map_err(|_| anyhow::anyhow!("{e}"))?;
    }
    if let Some((draft, option)) = choice {
        if let (Some(small), Some(large)) = (&draft.thumbnail, &draft.picture) {
            let _ = preview::save(manager, s.id, small, large);
        }
        if s.remember && moved.is_ok() {
            let last = Last {
                folder: s.folder.clone(),
                format: Some(option.label.clone()),
            };
            let _ = last.save(manager);
        }
    }
    moved.context("That folder could not be used, so the download is going to its first folder.")
}
fn read(number: u64, url: String, tx: &mpsc::Sender<Update>) -> Result<Draft> {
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
fn delete(manager: &Manager, id: u64) -> Result<()> {
    let job = manager.snapshot()?.into_iter().find(|j| j.id == id);
    if job.is_some_and(|j| matches!(j.state, State::Queued | State::Paused | State::Running)) {
        manager.control(id, Action::Cancel)?;
    }
    manager.remove(id)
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
    history: bool,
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
            Task::Read(number, folder) => {
                let (id, url) = match hold(&manager, &folder) {
                    Ok(held) => held,
                    Err(e) => {
                        self.send(Update::Read(number, Err(e.to_string())));
                        return Ok(());
                    }
                };
                let site = url::Url::parse(&url)?;
                self.send(Update::Held(
                    number,
                    id,
                    site.host_str().unwrap_or("").into(),
                ));
                thread::spawn(move || {
                    let draft = read(number, url, &tx)
                        .map(Box::new)
                        .map_err(|e| e.to_string());
                    let _ = tx.send(Update::Read(number, draft));
                });
            }
            Task::Keep(folder) => {
                let (id, _) = hold(&manager, &folder)?;
                self.started = None;
                settle(&manager, &Settle::defaults(id))?;
            }
            Task::Settle(s) => {
                self.started = None;
                settle(&manager, &s)?;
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
            Task::Remove(id) => delete(&manager, id)?,
            Task::Clear(ids) => manager.clear(&ids)?,
            Task::Open(id) => open(&[movie(&manager, id)?.as_os_str()])?,
            Task::Reveal(id) => open(&["-R".as_ref(), movie(&manager, id)?.as_os_str()])?,
            Task::Bonbon(id) => open(&[
                "-b".as_ref(),
                crate::menu::BONBON.as_ref(),
                movie(&manager, id)?.as_os_str(),
            ])?,
            Task::History(on) => self.history = on,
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
        history: false,
    };
    // Links whose choice was cut short when the app last closed.
    for j in c.manager.snapshot().unwrap_or_default() {
        if j.held
            && let Err(e) = settle(&c.manager, &Settle::defaults(j.id))
        {
            c.send(Update::Message(e.to_string()));
        }
    }
    let mut known = HashSet::new();
    let mut finished = HashSet::new();
    let mut previous = None;
    let mut logs: HashMap<u64, usize> = HashMap::new();
    let mut metadata_stamp = None;
    let mut trouble = String::new();
    // Whether artwork is still waiting to be loaded.
    let mut behind = false;
    loop {
        let wait = if behind { 0 } else { 300 };
        match rx.recv_timeout(Duration::from_millis(wait)) {
            Ok(task) => {
                if let Task::Watch(_) = task {
                    logs.clear();
                    metadata_stamp = None;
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
        let listed = |j: &&Snapshot| c.history || !j.cleared;
        // A long history loads its artwork a few at a time, newest first, so
        // that clicks are still answered in between.
        let mut budget = 16;
        behind = false;
        for j in jobs.iter().rev().filter(listed) {
            if budget == 0 {
                behind = true;
                break;
            }
            let has = known.contains(&j.id);
            if !has && let Some(img) = preview::thumbnail(&c.manager, j.id) {
                budget -= 1;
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
        // Release tracking state for downloads that are no longer listed.
        let shown: HashSet<_> = jobs.iter().filter(listed).map(|j| j.id).collect();
        known.retain(|id| shown.contains(id));
        finished.retain(|id| shown.contains(id));
        if let Some(id) = c.watched
            && let Ok(log) = c.manager.log(id)
            && logs.insert(id, log.len()) != Some(log.len())
        {
            c.send(Update::Log(id, log));
        }
        if let Some(id) = c.watched
            && let Ok(stamp) = c.manager.metadata_modified(id)
            && metadata_stamp != Some((id, stamp))
            && let Ok(doc) = c.manager.metadata(id)
        {
            metadata_stamp = Some((id, stamp));
            c.send(Update::Metadata(id, doc));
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
            .enqueue(yt_download::Download::new("https://example.org/watch", to))
            .unwrap()
    };
    let (gone, again, unlisted) = (add("1.mkv"), add("2.mkv"), add("3.mkv"));
    for id in [gone, unlisted] {
        manager.control(id, Action::Cancel).unwrap();
    }
    // `again` was listed when Clear was clicked, but is waiting by now.
    manager.clear(&[gone, again]).unwrap();
    let all = || manager.snapshot().unwrap();
    let cleared: Vec<_> = all().iter().map(|j| (j.id, j.cleared)).collect();
    assert_eq!(cleared, [(gone, true), (again, false), (unlisted, false)]);
    // Deleting forgets for good, whether it was over or still waiting.
    for id in [gone, again] {
        delete(&manager, id).unwrap();
    }
    let left: Vec<_> = all().iter().map(|j| j.id).collect();
    assert_eq!(left, [unlisted]);
}
#[test]
fn artwork_follows_what_is_listed() {
    let dir = tempfile::tempdir().unwrap();
    let manager = Manager::open(dir.path()).unwrap();
    let image = crate::fixture(0, [320, 180]);
    for n in 0..20 {
        let to = dir.path().join(format!("{n}.mkv"));
        let request = yt_download::Download::new("https://example.org/watch", to);
        let id = manager.enqueue(request).unwrap();
        manager.control(id, Action::Cancel).unwrap();
        preview::save(&manager, id, &image, &image).unwrap();
    }
    let ids: Vec<_> = (2..=20).collect();
    manager.clear(&ids).unwrap();
    let (tx, tasks) = mpsc::channel();
    let (updates, rx) = mpsc::channel();
    let worker = thread::spawn(move || control(manager, tasks, updates));
    let covers = |n: usize| -> Vec<u64> {
        let mut found = vec![];
        while found.len() < n {
            if let Update::Thumbnail(id, _) = rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                found.push(id);
            }
        }
        found
    };
    assert_eq!(covers(1), [1]);
    tx.send(Task::History(true)).unwrap();
    assert_eq!(covers(19), (2..=20).rev().collect::<Vec<_>>());
    drop(tx);
    worker.join().unwrap();
}

#[test]
fn a_saved_link_survives_whatever_happens() {
    let dir = tempfile::tempdir().unwrap();
    let manager = Manager::open(dir.path().join("queue")).unwrap();
    let first = dir.path().join("first");
    std::fs::create_dir(&first).unwrap();
    let hold = || {
        manager
            .hold("https://www.example.org/watch", &first)
            .unwrap()
    };
    let job = |id| {
        let jobs = manager.snapshot().unwrap();
        jobs.into_iter().find(|j| j.id == id).unwrap()
    };
    // Backing out before anything was read.
    let id = hold();
    assert!(job(id).held && job(id).state == State::Paused);
    settle(&manager, &Settle::defaults(id)).unwrap();
    assert!(!job(id).held && job(id).state == State::Queued);
    // Choosing a folder that has since gone still downloads, and says so.
    let id = hold();
    let draft = Draft {
        title: "A film".into(),
        options: vec![preview::Choice {
            label: "720p H.264".into(),
            selector: Some("22".into()),
            bytes: None,
        }],
        ..Draft::default()
    };
    let gone = Settle {
        choice: Some((Box::new(draft), 0)),
        folder: Some(dir.path().join("gone")),
        remember: true,
        ..Settle::defaults(id)
    };
    assert!(settle(&manager, &gone).is_err());
    let j = job(id);
    let to = first.canonicalize().unwrap().join("A film.mkv");
    assert_eq!(
        (j.state, j.format, j.destination),
        (State::Queued, Some("22".into()), to)
    );
    // With starting turned off it waits, but it is there.
    let settings = Settings {
        start: false,
        ..Settings::default()
    };
    settings.save(&manager).unwrap();
    let id = hold();
    settle(&manager, &Settle::defaults(id)).unwrap();
    assert!(!job(id).held && job(id).state == State::Paused);
}
#[test]
fn defaults_follow_the_last_format() {
    let ask = Settings::default();
    let best = Settings {
        best_quality: true,
        ..Settings::default()
    };
    let always = Settings {
        quality: Some("1080p".into()),
        ..Settings::default()
    };
    let limit = default_format(&always, Some("720p H.264")).unwrap();
    assert!(limit.starts_with("bv*[height<=1080]+ba/"), "{limit}");
    let limit = default_format(&ask, Some("720p H.264")).unwrap();
    assert!(limit.starts_with("bv*[height<=720]+ba/"), "{limit}");
    assert_eq!(default_format(&ask, Some("Audio only")).unwrap(), "ba/b");
    assert_eq!(default_format(&ask, Some("Original")), None);
    assert_eq!(default_format(&ask, None), None);
    assert_eq!(default_format(&best, Some("720p H.264")), None);
}
#[test]
fn closing_the_app_while_choosing_keeps_the_link() {
    let dir = tempfile::tempdir().unwrap();
    let manager = Manager::open(dir.path()).unwrap();
    // Starting is turned off, so that nothing is fetched here.
    let settings = Settings {
        start: false,
        ..Settings::default()
    };
    settings.save(&manager).unwrap();
    let id = manager
        .hold("https://example.org/watch", dir.path())
        .unwrap();
    let (tx, tasks) = mpsc::channel();
    let (updates, rx) = mpsc::channel();
    drop(tx);
    control(manager.clone(), tasks, updates);
    let jobs = manager.snapshot().unwrap();
    assert!(jobs[0].id == id && !jobs[0].held && jobs[0].state == State::Paused);
    assert!(!rx.try_iter().any(|u| matches!(u, Update::Message(_))));
}
