//! Headless queue. The runner lease is separate from the short transaction lock
//! so controls remain usable from another process during a transfer.
mod archive;
mod engine;
use State::*;
use anyhow::{Context, Result, bail, ensure};
use engine::{Backend, Engine};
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
enum State {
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
    identity: Option<String>,
    archive: Option<PathBuf>,
    #[serde(default)]
    again: bool,
    published: bool,
    progress: Option<String>,
    error: Option<String>,
}
#[derive(Serialize, Deserialize)]
struct Queue {
    version: u32,
    jobs: Vec<Job>,
}
struct Store(PathBuf);
impl Store {
    fn open() -> Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        let dir = match env::var_os("YT_DOWNLOAD_HOME") {
            Some(p) => PathBuf::from(p),
            None => PathBuf::from(env::var_os("HOME").context("missing HOME")?)
                .join(".config/yt-download"),
        };
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        Ok(Self(dir))
    }
    fn transaction<T>(&self, write: bool, f: impl FnOnce(&mut Vec<Job>) -> Result<T>) -> Result<T> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.0.join("queue.lock"))?;
        lock.lock()?;
        let path = self.0.join("queue.json");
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
            let mut tmp = tempfile::NamedTempFile::new_in(&self.0)?;
            serde_json::to_writer(&mut tmp, &q)?;
            tmp.flush()?;
            tmp.as_file().sync_all()?;
            tmp.persist(path)?;
            File::open(&self.0)?.sync_all()?;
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
    fn add(&self, url: &str, out: &str, opts: &[String]) -> Result<u64> {
        validate_url(url)?;
        let path = std::path::absolute(out)?;
        ensure!(
            path.extension().is_some_and(|s| s == "mkv"),
            "choose an .mkv destination"
        );
        let parent = path.parent().context("missing parent")?.canonicalize()?;
        let dest = parent.join(path.file_name().context("missing filename")?);
        let mut backend = Backend::YtDlp;
        let (mut format, mut browser) = (None, None);
        let mut options = opts.iter();
        while let Some(arg) = options.next() {
            match arg.as_str() {
                "--native" => {
                    super::fixture_url(url)?;
                    backend = Backend::Native
                }
                "--format" => format = Some(options.next().context("missing format")?.clone()),
                "--cookies-from-browser" => {
                    browser = Some(options.next().context("missing browser")?.clone())
                }
                _ => bail!("unknown job option"),
            }
        }
        ensure!(
            backend == Backend::YtDlp || (format.is_none() && browser.is_none()),
            "native fixtures do not support yt-dlp options"
        );
        self.transaction(true, |jobs| {
            ensure!(
                !dest.try_exists()?
                    && !jobs
                        .iter()
                        .any(|j| j.dest == dest && !matches!(j.state, Done | Cancelled | Archived)),
                "destination occupied"
            );
            let id = jobs
                .last()
                .map_or(0, |j| j.id)
                .checked_add(1)
                .context("job limit")?;
            let work = tempfile::Builder::new()
                .prefix(".yt-download-")
                .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
                .tempdir_in(&parent)?
                .keep();
            jobs.push(Job {
                id,
                backend,
                url: url.into(),
                dest,
                work,
                format,
                browser,
                state: Queued,
                title: None,
                identity: None,
                archive: None,
                again: false,
                published: false,
                progress: None,
                error: None,
            });
            Ok(id)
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
            .open(store.0.join("runner.lock"))?,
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
                    db.job(id, true, |j| {
                        if !matches!(j.state, Running | Recording) {
                            return Ok(false);
                        }
                        match result {
                            Ok(state) => {
                                j.state = state;
                                j.progress = None;
                                Ok(false)
                            }
                            Err(e) => {
                                j.state = Failed;
                                j.error = Some(e.to_string());
                                eprintln!("Job {id}: {e}");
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

pub(super) fn cli(args: &[String]) -> Result<()> {
    let store = Arc::new(Store::open()?);
    match args {
        [cmd, url, dest, opts @ ..] if cmd == "add" => println!("{}", store.add(url, dest, opts)?),
        [cmd] if cmd == "list" => store.transaction(false, |jobs| {
            for j in jobs {
                println!(
                    "{} {:?} {:?} {} {} {}",
                    j.id,
                    j.state,
                    j.backend,
                    j.dest.display(),
                    j.progress.as_deref().unwrap_or(""),
                    j.error.as_deref().unwrap_or("")
                )
            }
            Ok(())
        })?,
        [cmd, rest @ ..] if cmd == "run" && rest.len() <= 1 => run(
            store,
            rest.first().map(|s| s.parse()).transpose()?.unwrap_or(2),
        )?,
        [cmd, url] if cmd == "inspect" => {
            validate_url(url)?;
            engine::inspect(url)?
        }
        [cmd, id] => store.job(id.parse()?, true, |j| {
            j.state = match (cmd.as_str(), j.state) {
                ("pause", Queued | Running) => Paused,
                ("cancel", Queued | Paused | Running | Failed) => Cancelled,
                ("resume", Paused) | ("retry", Failed | Cancelled) => Queued,
                ("again", Archived) => {
                    j.again = true;
                    Queued
                }
                _ => bail!("invalid command or job state"),
            };
            Ok(())
        })?,
        _ => bail!(
            "queue add URL OUTPUT.mkv [--format FORMAT] [--cookies-from-browser BROWSER] [--native] | inspect URL | list | run [N] | pause/resume/cancel/retry/again ID"
        ),
    }
    Ok(())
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
        let store = Store(dir.path().to_owned());
        assert!(store.transaction(true, |_| Ok(())).is_err());
        assert_eq!(fs::read_to_string(path)?, contents);
        Ok(())
    }
}
