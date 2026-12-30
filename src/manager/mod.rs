//! Headless queue. The runner lease is separate from the short transaction lock
//! so controls remain usable from another process during a transfer.
mod archive;
mod engine;
mod log;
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
}
#[derive(Serialize, Deserialize)]
struct Queue {
    version: u32,
    jobs: Vec<Job>,
}
struct Store {
    directory: PathBuf,
    subscribers: std::sync::Mutex<Vec<std::sync::mpsc::SyncSender<()>>>,
}
impl Store {
    fn transaction<T>(&self, write: bool, f: impl FnOnce(&mut Vec<Job>) -> Result<T>) -> Result<T> {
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
                jobs: vec![],
            },
            Err(e) => return Err(e.into()),
        };
        ensure!(q.version == 1, "unsupported queue version");
        let result = f(&mut q.jobs)?;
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
    fn add(&self, request: Download, unique: bool) -> Result<Option<u64>> {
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
        self.transaction(true, |jobs| {
            let id = jobs
                .last()
                .map_or(0, |j| j.id)
                .checked_add(1)
                .context("job limit")?;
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
            ensure!(
                !dest.try_exists()?
                    && !jobs
                        .iter()
                        .any(|j| j.dest == dest && !matches!(j.state, Done | Cancelled | Archived)),
                "destination occupied"
            );
            let work = tempfile::Builder::new()
                .prefix(".yt-download-")
                .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
                .tempdir_in(&parent)?
                .keep();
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
            });
            Ok(Some(id))
        })
    }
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

/// Inspect one link and ask yt-dlp for artwork in an empty temporary directory.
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
    pub fn enqueue(&self, request: Download) -> Result<u64> {
        self.0.add(request, false)?.context("missing job")
    }
    /// Atomically skip active URLs and suffix the destination with the job ID.
    pub fn enqueue_unique(&self, request: Download) -> Result<Option<u64>> {
        self.0.add(request, true)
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
        // The next job may be given this number.
        log::forget(&self.0.directory, id);
        for name in [format!("{id}"), format!("{id}.jpg")] {
            let _ = fs::remove_file(self.artwork_dir().join(name));
        }
        Ok(())
    }
    pub fn control(&self, id: u64, action: Action) -> Result<()> {
        self.0.job(id, true, |j| {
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
