//! Headless queue. The runner lease is separate from the short transaction lock
//! so controls remain usable from another process during a transfer.
mod archive;
mod container;
mod engine;
mod log;
mod metadata;
mod transfer;
use State::*;
use anyhow::{Context, Result, bail, ensure};
pub use engine::Backend;
use engine::Engine;
pub use log::LogLine;
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::Duration,
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub enum State {
    Queued,
    Running,
    Paused,
    Cancelled,
    Failed,
    Archived,
    Recording,
    Done,
}
#[derive(Clone, Serialize, Deserialize)]
struct Job {
    id: u64,
    backend: Backend,
    url: String,
    dest: PathBuf,
    work: PathBuf,
    format: Option<String>,
    browser: Option<String>,
    state: State,
    title: Option<String>,
    #[serde(default)]
    resolved_format: Option<String>,
    identity: Option<String>,
    archive: Option<PathBuf>,
    #[serde(default)]
    again: bool,
    published: bool,
    progress: Option<String>,
    error: Option<String>,
    /// Length in seconds.
    #[serde(default)]
    duration: Option<f64>,
    /// The source's upload date, YYYYMMDD.
    #[serde(default)]
    uploaded: Option<String>,
    /// When the movie was published, in seconds since 1970.
    #[serde(default)]
    finished: Option<u64>,
    /// Kept safe while its format and folder are being chosen.
    #[serde(default)]
    held: bool,
    /// Still named after the site. The title replaces that once it is known.
    #[serde(default)]
    unnamed: bool,
    /// Hidden from the list of downloads, but kept in the history.
    #[serde(default)]
    cleared: bool,
}
#[derive(Serialize, Deserialize)]
struct Queue {
    version: u32,
    #[serde(default)]
    last_id: u64,
    jobs: Vec<Job>,
}
struct Store {
    directory: PathBuf,
    subscribers: std::sync::Mutex<Vec<std::sync::mpsc::SyncSender<()>>>,
}
impl Store {
    fn transaction<T>(&self, write: bool, f: impl FnOnce(&mut Vec<Job>) -> Result<T>) -> Result<T> {
        self.with_queue(write, |q| f(&mut q.jobs))
    }
    fn with_queue<T>(&self, write: bool, f: impl FnOnce(&mut Queue) -> Result<T>) -> Result<T> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.directory.join("queue.lock"))?;
        lock.lock()?;
        let path = self.directory.join("queue.json");
        let mut q: Queue = match File::open(&path) {
            Ok(file) => serde_json::from_reader(file)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Queue {
                version: 1,
                last_id: 0,
                jobs: vec![],
            },
            Err(e) => return Err(e.into()),
        };
        ensure!(q.version == 1, "unsupported queue version");
        // Never let a late worker or a thumbnail update target a newly reused job ID.
        q.last_id = q.last_id.max(q.jobs.last().map_or(0, |job| job.id));
        let result = f(&mut q)?;
        if write {
            let mut tmp = tempfile::NamedTempFile::new_in(&self.directory)?;
            serde_json::to_writer(&mut tmp, &q)?;
            tmp.flush()?;
            tmp.as_file().sync_all()?;
            tmp.persist(path)?;
            File::open(&self.directory)?.sync_all()?;
            self.subscribers.lock().unwrap().retain(|tx| {
                !matches!(
                    tx.try_send(()),
                    Err(std::sync::mpsc::TrySendError::Disconnected(_))
                )
            });
        }
        Ok(result)
    }
    fn job<T>(&self, id: u64, write: bool, f: impl FnOnce(&mut Job) -> Result<T>) -> Result<T> {
        self.transaction(write, |jobs| {
            f(jobs
                .iter_mut()
                .find(|j| j.id == id)
                .context("unknown job")?)
        })
    }
    /// A held job's destination only gives the folder.
    fn add(&self, request: Download, unique: bool, held: bool) -> Result<Option<u64>> {
        let Download {
            url,
            destination: out,
            backend,
            format,
            browser,
            paused,
        } = request;
        validate_url(&url)?;
        let path = std::path::absolute(out)?;
        ensure!(
            path.extension().is_some_and(|s| s == "mkv"),
            "choose an .mkv destination"
        );
        let parent = path.parent().context("missing parent")?.canonicalize()?;
        let mut dest = parent.join(path.file_name().context("missing filename")?);
        if backend == Backend::Native {
            crate::native::fixture_url(&url)?;
        }
        ensure!(
            backend == Backend::YtDlp || (format.is_none() && browser.is_none()),
            "native fixtures do not support yt-dlp options"
        );
        self.with_queue(true, |q| {
            let jobs = &mut q.jobs;
            let id = q.last_id.checked_add(1).context("job limit")?;
            if unique {
                if jobs.iter().any(|j| {
                    j.url == url && matches!(j.state, Running | Queued | Recording | Paused)
                }) {
                    return Ok(None);
                }
                let stem = dest
                    .file_stem()
                    .context("missing filename")?
                    .to_string_lossy();
                dest = parent.join(format!("{stem} - {id}.mkv"));
            }
            if held {
                let site = url::Url::parse(&url)?;
                let site = site.host_str().unwrap_or("").trim_start_matches("www.");
                dest = free_name(&parent, site, jobs, None);
            }
            ensure!(
                !dest.try_exists()?
                    && !jobs
                        .iter()
                        .any(|j| j.dest == dest && !matches!(j.state, Done | Cancelled | Archived)),
                "destination occupied"
            );
            let work = work_dir(&parent)?;
            q.last_id = id;
            jobs.push(Job {
                id,
                backend,
                url,
                dest,
                work,
                format,
                browser,
                state: if paused { Paused } else { Queued },
                title: None,
                resolved_format: None,
                identity: None,
                archive: None,
                again: false,
                published: false,
                progress: None,
                error: None,
                duration: None,
                uploaded: None,
                finished: None,
                held,
                unnamed: held,
                cleared: false,
            });
            Ok(Some(id))
        })
    }
}
/// A private staging directory beside the destination.
fn work_dir(parent: &Path) -> Result<PathBuf> {
    Ok(tempfile::Builder::new()
        .prefix(".yt-download-")
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir_in(parent)?
        .keep())
}
/// A free .mkv path named after the video. Cleared downloads give up their
/// names, though not their movies.
fn free_name(folder: &Path, title: &str, jobs: &[Job], except: Option<u64>) -> PathBuf {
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
    let taken = |p: &Path| {
        p.exists()
            || jobs
                .iter()
                .any(|j| Some(j.id) != except && !j.cleared && j.dest.as_path() == p)
    };
    (1..)
        .map(|n| match n {
            1 => folder.join(format!("{name}.mkv")),
            n => folder.join(format!("{name} {n}.mkv")),
        })
        .find(|p| !taken(p))
        .unwrap()
}
fn validate_url(s: &str) -> Result<()> {
    let url = url::Url::parse(s)?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && !s.contains(['\r', '\n']),
        "expected a public HTTP(S) page URL without credentials"
    );
    Ok(())
}

fn run(store: Arc<Store>, limit: usize) -> Result<()> {
    ensure!((1..=16).contains(&limit), "choose 1–16 workers");
    let lease = Arc::new(
        File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(store.directory.join("runner.lock"))?,
    );
    lease.try_lock().context("queue already running")?;
    store.transaction(true, |jobs| {
        for job in jobs {
            if job.state == Running {
                job.state = Queued
            }
        }
        Ok(())
    })?;
    let mut active = Vec::<(u64, thread::JoinHandle<Result<bool>>)>::new();
    let mut failed = false;
    loop {
        while active.len() < limit {
            let next = store.transaction(false, |jobs| {
                Ok(jobs
                    .iter()
                    .find(|j| {
                        matches!(j.state, Queued | Recording)
                            && !active.iter().any(|(id, _)| *id == j.id)
                    })
                    .map(|j| j.id))
            })?;
            let Some(id) = next else { break };
            let job = store.job(id, true, |j| {
                if !matches!(j.state, Queued | Recording) {
                    return Ok(None);
                }
                if j.state == Queued {
                    j.state = Running
                }
                j.error = None;
                j.progress = None;
                Ok(Some(j.clone()))
            })?;
            let Some(job) = job else { continue };
            let db = store.clone();
            let lock = lease.clone();
            active.push((
                id,
                thread::spawn(move || {
                    let worker = engine::Worker {
                        db: &db,
                        job: &job,
                        lease: &lock,
                    };
                    let result = job.backend.execute(&worker);
                    let gone = db.transaction(false, |jobs| Ok(!jobs.iter().any(|j| j.id == id)));
                    if gone? {
                        return Ok(false);
                    }
                    db.job(id, true, |j| {
                        if !matches!(j.state, Running | Recording) {
                            return Ok(false);
                        }
                        match result {
                            Ok(state) => {
                                if state == Archived {
                                    log::note(&db.directory, id, "Already in your archive");
                                }
                                j.state = state;
                                j.progress = None;
                                Ok(false)
                            }
                            Err(e) => {
                                j.state = Failed;
                                let e = e.to_string();
                                log::note(&db.directory, id, &format!("Stopped. {e}"));
                                j.error = Some(e);
                                Ok(true)
                            }
                        }
                    })
                }),
            ));
        }
        if active.is_empty() {
            break;
        }
        thread::sleep(Duration::from_millis(100));
        for i in (0..active.len()).rev() {
            if active[i].1.is_finished() {
                failed |= active
                    .swap_remove(i)
                    .1
                    .join()
                    .map_err(|_| anyhow::anyhow!("worker panic"))??;
            }
        }
    }
    ensure!(!failed, "one or more jobs failed");
    Ok(())
}

/// A single download. The URL is persisted verbatim, so supply a stable page URL.
#[derive(Clone)]
pub struct Download {
    pub url: String,
    pub destination: PathBuf,
    pub backend: Backend,
    pub format: Option<String>,
    /// None uses the jar configured by yt-dlp's `--cookies`, if any. Use "off"
    /// for no cookies, "configured-jar" to require the jar, or a browser selector.
    pub browser: Option<String>,
    /// Add it paused, to be started with Resume.
    pub paused: bool,
}
impl Download {
    pub fn new(url: impl Into<String>, destination: impl Into<PathBuf>) -> Self {
        Self {
            url: url.into(),
            destination: destination.into(),
            backend: Backend::YtDlp,
            format: None,
            browser: None,
            paused: false,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Pause,
    Resume,
    Cancel,
    Retry,
    Again,
    RetryWithJar,
    /// Retry with the sign-in from this browser's default profile.
    RetryWithBrowser(Browser),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Browser {
    Safari,
    Chrome,
    Brave,
    Firefox,
}
impl Browser {
    pub const ALL: [Self; 4] = [Self::Safari, Self::Chrome, Self::Brave, Self::Firefox];
    pub fn name(self) -> &'static str {
        match self {
            Self::Safari => "Safari",
            Self::Chrome => "Chrome",
            Self::Brave => "Brave",
            Self::Firefox => "Firefox",
        }
    }
}

/// Progress of the current stream, which may change between video and audio.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub bytes: u64,
    pub total: Option<u64>,
    pub bytes_per_second: Option<f64>,
    pub eta_seconds: Option<u64>,
}
impl Progress {
    fn parse(raw: &str) -> Option<Self> {
        let mut fields = raw.split_whitespace();
        Some(Self {
            bytes: fields.next()?.parse().ok()?,
            total: fields.next().and_then(|s| s.parse().ok()),
            bytes_per_second: fields.next().and_then(|s| s.parse().ok()),
            eta_seconds: fields.next().and_then(|s| s.parse().ok()),
        })
    }
}
/// Public job view. Excludes credential selectors, raw URLs and staging details.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub id: u64,
    pub state: State,
    pub backend: Backend,
    pub destination: PathBuf,
    pub title: Option<String>,
    pub resolved_format: Option<String>,
    pub source_host: Option<String>,
    pub format: Option<String>,
    pub progress: Option<Progress>,
    pub error: Option<String>,
    pub published: bool,
    /// Length in seconds.
    pub duration: Option<f64>,
    /// The source's upload date, YYYYMMDD.
    pub uploaded: Option<String>,
    /// When the movie was published, in seconds since 1970.
    pub finished: Option<u64>,
    /// Its format and folder are still being chosen.
    pub held: bool,
    /// Hidden from the list of downloads, but kept in the history.
    pub cleared: bool,
}
pub struct Inspection {
    pub metadata: serde_json::Value,
    pub formats: serde_json::Value,
}
/// Ask yt-dlp for metadata and format descriptions, using its configured
/// cookie jar if any. Blocks on network I/O.
pub fn inspect(url: &str) -> Result<Inspection> {
    validate_url(url)?;
    engine::inspect(url, None, &mut |_| {})
}

/// Inspect one link and fetch its artwork in an empty temporary directory.
pub fn inspect_with_artwork(url: &str, dir: &Path) -> Result<Inspection> {
    inspect_with_log(url, dir, &mut |_| {})
}

/// `inspect_with_artwork`, reporting each cleaned log line as it arrives.
pub fn inspect_with_log(url: &str, dir: &Path, log: &mut dyn FnMut(LogLine)) -> Result<Inspection> {
    validate_url(url)?;
    ensure!(
        dir.read_dir()?.next().is_none(),
        "expected an empty artwork directory"
    );
    engine::inspect(url, Some(dir), log)
}

/// Cloneable, thread-safe handle. Clones share change notifications.
#[derive(Clone)]
pub struct Manager(Arc<Store>);
impl Manager {
    /// Use YT_DOWNLOAD_HOME or ~/.config/yt-download.
    pub fn open_default() -> Result<Self> {
        let dir = match env::var_os("YT_DOWNLOAD_HOME") {
            Some(p) => PathBuf::from(p),
            None => PathBuf::from(env::var_os("HOME").context("missing HOME")?)
                .join(".config/yt-download"),
        };
        Self::open(dir)
    }
    /// Open a private queue without changing the process environment.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        let dir = std::path::absolute(path)?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        Ok(Self(Arc::new(Store {
            directory: dir,
            subscribers: Default::default(),
        })))
    }
    /// Local, profile-specific cache for disposable client artwork.
    pub fn artwork_dir(&self) -> PathBuf {
        self.0.directory.join("artwork")
    }
    /// This job's log, oldest line first. Links, cookies and account details
    /// are removed before a line is stored.
    pub fn log(&self, id: u64) -> Result<Vec<LogLine>> {
        log::read(&self.0.directory, id)
    }
    /// Cheap change detection for clients following a job from another process.
    pub fn metadata_modified(&self, id: u64) -> Result<Option<std::time::SystemTime>> {
        match fs::metadata(metadata::path(&self.0.directory, id)) {
            Ok(m) => Ok(Some(m.modified()?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    /// Descriptive fields from the last extraction, without request credentials.
    pub fn metadata(&self, id: u64) -> Result<Option<serde_json::Value>> {
        match File::open(metadata::path(&self.0.directory, id)) {
            Ok(file) => Ok(Some(serde_json::from_reader(file)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    pub fn enqueue(&self, request: Download) -> Result<u64> {
        self.0.add(request, false, false)?.context("missing job")
    }
    /// Save a link before anything else is known about it, so that it cannot be
    /// lost. It waits, paused, for `settle` or `control`.
    pub fn hold(&self, url: &str, folder: &Path) -> Result<u64> {
        let mut request = Download::new(url, folder.join("held.mkv"));
        request.paused = true;
        self.0.add(request, false, true)?.context("missing job")
    }
    /// Give a held link its format, and its title and folder if they are known.
    /// Without a title, the download names itself when it runs.
    pub fn settle(
        &self,
        id: u64,
        format: Option<String>,
        title: Option<&str>,
        folder: Option<&Path>,
        start: bool,
    ) -> Result<()> {
        let old = self.0.transaction(true, |jobs| {
            let at = jobs
                .iter()
                .position(|j| j.id == id && j.held)
                .context("This download is no longer waiting for a choice.")?;
            let mut job = jobs[at].clone();
            let mut old = None;
            let mut parent = job.dest.parent().context("missing parent")?.to_owned();
            if let Some(folder) = folder {
                let folder = folder
                    .canonicalize()
                    .context("That folder is not there any more.")?;
                if folder != parent {
                    old = Some(std::mem::replace(&mut job.work, work_dir(&folder)?));
                    parent = folder;
                    let name = job.dest.file_stem().unwrap_or_default().to_string_lossy();
                    job.dest = free_name(&parent, &name, jobs, Some(id));
                }
            }
            if let Some(title) = title {
                job.dest = free_name(&parent, title, jobs, Some(id));
                job.title = Some(title.into());
                job.unnamed = false;
            }
            job.format = format;
            job.held = false;
            job.state = if start { Queued } else { Paused };
            jobs[at] = job;
            Ok(old)
        })?;
        if let Some(old) = old {
            // Nothing was ever put in it.
            let _ = fs::remove_dir(old);
        }
        Ok(())
    }
    /// Atomically skip active URLs and suffix the destination with the job ID.
    pub fn enqueue_unique(&self, request: Download) -> Result<Option<u64>> {
        self.0.add(request, true, false)
    }
    pub fn snapshot(&self) -> Result<Vec<Snapshot>> {
        self.0.transaction(false, |jobs| {
            Ok(jobs
                .iter()
                .map(|j| Snapshot {
                    id: j.id,
                    state: j.state,
                    backend: j.backend,
                    destination: j.dest.clone(),
                    title: j.title.clone(),
                    resolved_format: j.resolved_format.clone(),
                    source_host: url::Url::parse(&j.url)
                        .ok()
                        .and_then(|u| u.host_str().map(str::to_owned)),
                    format: j.format.clone(),
                    progress: j.progress.as_deref().and_then(Progress::parse),
                    error: j.error.clone(),
                    published: j.published,
                    duration: j.duration,
                    uploaded: j.uploaded.clone(),
                    finished: j.finished,
                    held: j.held,
                    cleared: j.cleared,
                })
                .collect())
        })
    }
    /// Subscribe before taking your initial snapshot. Notifications coalesce and
    /// cover commits through this handle and its clones. Refresh separately for
    /// changes made by other processes or independently opened handles.
    pub fn subscribe(&self) -> std::sync::mpsc::Receiver<()> {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        self.0.subscribers.lock().unwrap().push(tx);
        rx
    }
    /// Drain runnable jobs, blocking until idle. Errors on individual jobs
    /// remain in their snapshots. Paused jobs require Resume and another run
    /// if the runner has already exited.
    pub fn run(&self, limit: usize) -> Result<()> {
        run(self.0.clone(), limit)
    }
    /// Drain on a background thread without requiring an async runtime.
    pub fn spawn(&self, limit: usize) -> thread::JoinHandle<Result<()>> {
        let manager = self.clone();
        thread::spawn(move || manager.run(limit))
    }
    /// Hide these from the list of downloads, except any that are not over.
    /// They keep everything they had, and stay in the history until `remove`.
    pub fn clear(&self, ids: &[u64]) -> Result<()> {
        self.0.transaction(true, |jobs| {
            for j in jobs {
                if ids.contains(&j.id) && matches!(j.state, Done | Cancelled | Archived) {
                    j.cleared = true;
                }
            }
            Ok(())
        })
    }
    /// Forget a job that is no longer running, with its log, artwork and any
    /// partial data. A saved movie stays where it is.
    pub fn remove(&self, id: u64) -> Result<()> {
        let job = self.0.transaction(true, |jobs| {
            let at = jobs
                .iter()
                .position(|j| j.id == id)
                .context("unknown job")?;
            ensure!(
                matches!(jobs[at].state, Failed | Cancelled | Archived | Done),
                "cancel this download first"
            );
            Ok(jobs.remove(at))
        })?;
        // Only ever the private staging directory that `add` created.
        if job
            .work
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with(".yt-download-"))
        {
            let _ = fs::remove_dir_all(&job.work);
        }
        log::forget(&self.0.directory, id);
        let _ = fs::remove_file(metadata::path(&self.0.directory, id));
        for name in [format!("{id}"), format!("{id}.jpg")] {
            let _ = fs::remove_file(self.artwork_dir().join(name));
        }
        Ok(())
    }
    pub fn control(&self, id: u64, action: Action) -> Result<()> {
        self.0.transaction(true, |jobs| {
            let at = jobs
                .iter()
                .position(|j| j.id == id)
                .context("unknown job")?;
            // Another download may have taken the name since this was cleared.
            let dest = &jobs[at].dest;
            let renamed = if jobs[at].cleared
                && jobs.iter().any(|j| j.id != id && j.dest == *dest)
                && let Some(folder) = dest.parent()
            {
                let name = dest.file_stem().unwrap_or_default().to_string_lossy();
                Some(free_name(folder, &name, jobs, Some(id)))
            } else {
                None
            };
            let j = &mut jobs[at];
            let note = match action {
                Action::Pause => "Paused",
                Action::Resume => "Resumed",
                Action::Cancel => "Cancelled",
                Action::Again => "Downloading again",
                _ => "Trying again",
            };
            j.state = match (action, j.state) {
                (Action::Pause, Queued | Running) => Paused,
                (Action::Cancel, Queued | Paused | Running | Failed) => Cancelled,
                (Action::Resume, Paused) | (Action::Retry, Failed | Cancelled) => Queued,
                (Action::RetryWithJar, Failed) if j.backend == Backend::YtDlp && !j.published => {
                    j.browser = Some("configured-jar".into());
                    j.error = None;
                    Queued
                }
                (Action::RetryWithBrowser(b), Failed)
                    if j.backend == Backend::YtDlp && !j.published =>
                {
                    j.browser = Some(b.name().to_lowercase());
                    j.error = None;
                    Queued
                }
                (Action::Again, Archived) => {
                    j.again = true;
                    Queued
                }
                _ => bail!("invalid action for job state"),
            };
            j.held = false;
            // Back in the list, now that there is something to follow.
            j.cleared = false;
            if let Some(dest) = renamed {
                j.dest = dest;
            }
            log::note(&self.0.directory, id, note);
            Ok(())
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_credentials_and_non_web_inputs() {
        for input in [
            "file:///tmp/foo",
            "https://user:pass@example.com",
            "--exec",
            "https://example.com/\n",
        ] {
            assert!(validate_url(input).is_err());
        }
        assert!(validate_url("https://example.com/watch?v=abc").is_ok());
    }

    #[test]
    fn names_are_safe_and_free() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store {
            directory: dir.path().to_owned(),
            subscribers: Default::default(),
        };
        let folder = dir.path().canonicalize()?;
        let next = |title: &str| {
            let name = store.transaction(false, |jobs| Ok(free_name(&folder, title, jobs, None)));
            name.unwrap()
        };
        assert_eq!(next("AC/DC: live"), folder.join("AC-DC- live.mkv"));
        assert_eq!(next(" ../x"), folder.join("-x.mkv"));
        assert_eq!(next(".."), folder.join("Video.mkv"));
        fs::write(folder.join("One.mkv"), "")?;
        let request = Download::new("https://example.org/", folder.join("One 2.mkv"));
        store.add(request, false, false)?;
        assert_eq!(next("One"), folder.join("One 3.mkv"));
        Ok(())
    }

    #[test]
    fn unknown_queue_version_is_preserved() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("queue.json");
        let contents = r#"{"version":99,"jobs":[]}"#;
        fs::write(&path, contents)?;
        let store = Store {
            directory: dir.path().to_owned(),
            subscribers: Default::default(),
        };
        assert!(store.transaction(true, |_| Ok(())).is_err());
        assert_eq!(fs::read_to_string(path)?, contents);
        Ok(())
    }
}
