use super::*;
use serde_json::Value;
use std::{
    io::{BufRead, BufReader},
    os::unix::{fs::MetadataExt, io::AsRawFd, process::CommandExt},
    process::{Command, Stdio},
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub enum Backend {
    /// Website extraction by yt-dlp. Transport and muxing run in this process.
    YtDlp,
    /// Portable MKV checkpoint experiment, restricted to local fixtures.
    Native,
}

pub(super) struct Worker<'a> {
    pub db: &'a Store,
    pub job: &'a Job,
    pub lease: &'a File,
}

pub(super) trait Engine {
    fn download(&self, w: &Worker) -> Result<State>;
    fn execute(&self, w: &Worker) -> Result<State> {
        let j = w.job;
        if !j.published {
            ensure!(
                j.work.is_dir() && !j.work.is_symlink(),
                "missing private work directory"
            );
            let stage = j.work.join("movie.mkv");
            if !landed(&j.work, &j.dest) {
                abandon_move(&j.work, &j.dest)?;
                ensure!(!j.dest.try_exists()?, "destination occupied");
                if self.download(w)? == Archived {
                    return Ok(Archived);
                }
                container::verify(&stage)?;
            }
            w.db.job(j.id, true, |job| {
                ensure!(job.state == Running, "stopped");
                if !landed(&job.work, &job.dest) {
                    ensure!(stage.symlink_metadata()?.is_file(), "unsafe staging file");
                    File::open(&stage)?.sync_all()?;
                    publish(&job.work, &job.dest)?;
                }
                job.published = true;
                job.state = Recording;
                Ok(())
            })?;
        }
        // The download may have found its name and archive on the way.
        let j = &w.db.job(j.id, false, |job| Ok(job.clone()))?;
        let (path, id) = (j.archive.clone(), j.identity.clone());
        ensure!(
            landed(&j.work, &j.dest),
            "published movie missing or replaced"
        );
        if let (Some(p), Some(id)) = (path, id) {
            archive::check(&p, &id, &[], true)
                .context("movie published, retry archive recording")?;
        }
        w.db.job(j.id, true, |job| {
            job.state = Done;
            job.progress = None;
            job.finished = Some(log::now());
            Ok(())
        })?;
        let folder = j.dest.parent().unwrap_or(Path::new("/"));
        let folder = match env::var_os("HOME").map(PathBuf::from) {
            Some(home) if folder.starts_with(&home) => {
                Path::new("~").join(folder.strip_prefix(&home)?)
            }
            _ => folder.to_owned(),
        };
        let text = format!("Saved in {}", folder.display());
        log::note(&w.db.directory, j.id, &text);
        // Only remove our own private staging directory after durable completion.
        if landed(&j.work, &j.dest) {
            let _ = fs::remove_file(j.work.join("movie.mkv"));
            let _ = fs::remove_file(j.work.join(MOVING));
            if j.backend == Backend::Native {
                let _ = fs::remove_file(j.work.join("partial.mkv"));
            }
            if let Ok(entries) = fs::read_dir(&j.work) {
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    if name.starts_with("source-")
                        && (name.ends_with(".part")
                            || name.ends_with(".segments")
                            || name.ends_with(".validator"))
                    {
                        let _ = fs::remove_file(entry.path());
                    }
                }
            }
            let _ = fs::remove_dir(&j.work);
        }
        Ok(Done)
    }
}
/// Marks a work directory whose movie is being moved, not linked, into place.
const MOVING: &str = "moving";

/// Put the finished movie at its destination, never replacing a file there.
fn publish(work: &Path, dest: &Path) -> Result<()> {
    let stage = work.join("movie.mkv");
    match fs::hard_link(&stage, dest) {
        // exFAT and some network volumes have no hard links.
        Err(e)
            if matches!(
                e.raw_os_error(),
                Some(libc::ENOTSUP | libc::EOPNOTSUPP | libc::EPERM)
            ) =>
        {
            move_into_place(work, dest)
        }
        result => result.with_context(|| blocked(dest)),
    }
}
/// Claim the name with an empty file, then rename the movie over that claim.
/// The marker lets an interrupted move be told apart from someone else's file.
fn move_into_place(work: &Path, dest: &Path) -> Result<()> {
    let marker = work.join(MOVING);
    File::create(&marker)?.sync_all()?;
    if let Err(e) = File::create_new(dest) {
        let _ = fs::remove_file(marker);
        return Err(e).with_context(|| blocked(dest));
    }
    if let Err(e) = fs::rename(work.join("movie.mkv"), dest) {
        abandon_move(work, dest)?;
        return Err(e).context("cannot move the movie into place");
    }
    Ok(())
}
fn blocked(dest: &Path) -> &'static str {
    if dest.symlink_metadata().is_ok() {
        "destination occupied"
    } else {
        "cannot write to the destination folder"
    }
}
/// The movie is at its destination, by link or by a completed move.
fn landed(work: &Path, dest: &Path) -> bool {
    let stage = work.join("movie.mkv");
    same_file(&stage, dest)
        || work.join(MOVING).is_file()
            && matches!(stage.try_exists(), Ok(false))
            && dest
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() > 0)
}
/// Clear an interrupted move, removing only the empty file it claimed.
fn abandon_move(work: &Path, dest: &Path) -> Result<()> {
    let marker = work.join(MOVING);
    if marker.try_exists()? {
        if dest
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() == 0)
        {
            fs::remove_file(dest)?;
        }
        fs::remove_file(marker)?;
    }
    Ok(())
}
fn same_file(a: &Path, b: &Path) -> bool {
    matches!((a.symlink_metadata(),b.symlink_metadata()),(Ok(a),Ok(b)) if a.is_file() && b.is_file() && a.dev()==b.dev() && a.ino()==b.ino())
}

fn ytdlp() -> Command {
    let mut c = Command::new("yt-dlp");
    c.args([
        "--ignore-config",
        "--no-cache-dir",
        "--no-playlist",
        "--playlist-end",
        "1",
        "--no-warnings",
        "--no-colors",
    ]);
    c
}
// Select explicit streams even on machines with no external merger installed.
// A private jar receives extraction-time cookies, including browser imports.
fn extraction(
    url: &str,
    format: Option<&str>,
    browser: Option<&str>,
) -> Result<(Command, tempfile::NamedTempFile)> {
    let mut cmd = ytdlp();
    let jar = match browser {
        None => archive::cookie_jar()?,
        Some("configured-jar") => {
            Some(archive::cookie_jar()?.context("No --cookies file configured in yt-dlp")?)
        }
        Some("off") => None,
        Some(name) => {
            cmd.arg("--cookies-from-browser").arg(name);
            None
        }
    };
    let jar = match jar {
        Some(file) => file,
        None => {
            let mut tmp = tempfile::NamedTempFile::new()?;
            writeln!(tmp, "# Netscape HTTP Cookie File")?;
            tmp
        }
    };
    cmd.arg("--cookies").arg(jar.path()).args([
        "-f",
        format.unwrap_or("bv*+ba/b"),
        "--no-quiet",
        "--simulate",
        "--dump-json",
        "--",
        url,
    ]);
    Ok((cmd, jar))
}
pub(super) fn inspect(
    url: &str,
    artwork: Option<&Path>,
    log: &mut dyn FnMut(LogLine),
) -> Result<Inspection> {
    let (mut cmd, jar) = extraction(url, None, None)?;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let errors = drain(child.stderr.take().unwrap(), |_| {});
    let mut found = vec![];
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let line = line?;
        if is_data(&line) {
            found.push(line);
        } else if let Some(text) = log::clean(&line) {
            log(LogLine::now(text));
        }
    }
    let status = child.wait()?;
    let errors = errors.join().unwrap_or_default();
    ensure!(
        status.success(),
        "{}",
        reason(&errors).unwrap_or("yt-dlp could not read this link.")
    );
    let data: Value = serde_json::from_str(found.first().context("missing metadata")?)?;
    if let Some(dir) = artwork {
        let _ = transfer::Client::new(&jar)?.artwork(&data, dir);
    }
    let mut metadata = metadata::document(&data);
    let formats = metadata
        .as_object_mut()
        .and_then(|o| o.remove("formats"))
        .unwrap_or(Value::Null);
    Ok(Inspection { metadata, formats })
}
/// The JSON we ask yt-dlp to print, as opposed to its "[site] message" lines.
fn is_data(line: &str) -> bool {
    line.starts_with("{")
        || line == "null"
        || (line.starts_with("[") && line.len() > 1 && {
            let next = line.as_bytes()[1];
            next == b'{' || next == b']'
        })
}
/// Read a stream to its end, passing on each line. Returns its first 64 KB.
fn drain(
    stream: impl std::io::Read + Send + 'static,
    mut each: impl FnMut(&str) + Send + 'static,
) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut input = BufReader::new(stream);
        let mut kept = String::new();
        let mut line = vec![];
        while input.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
            let text = String::from_utf8_lossy(&line);
            each(&text);
            if kept.len() < 65536 {
                kept.push_str(&text);
            }
            line.clear();
        }
        kept
    })
}
fn identity(v: &Value) -> Result<String> {
    let key = v["extractor_key"].as_str().context("missing extractor")?;
    let id = v["id"].as_str().context("missing media ID")?;
    ensure!(
        !key.is_empty()
            && !id.is_empty()
            && !id.contains(['\r', '\n'])
            && !key.contains(char::is_whitespace),
        "invalid media identity"
    );
    Ok(format!("{} {id}", key.to_lowercase()))
}
impl Engine for Backend {
    fn download(&self, w: &Worker) -> Result<State> {
        let j = w.job;
        match self {
            Backend::Native => {
                let part = j.work.join("partial.mkv");
                use crate::native::{Commit, Operation, execute};
                let stage = j.work.join("movie.mkv");
                let part = part.to_str().context("native path requires UTF-8")?;
                let stage = stage.to_str().context("native path requires UTF-8")?;
                let mut report = |commit| {
                    w.db.job(j.id, true, |job| {
                        ensure!(job.state == Running, "stopped");
                        if let Commit::Single(bytes, total) = commit {
                            job.progress = Some(format!("{bytes} {total} NA NA"));
                        }
                        Ok(())
                    })
                };
                if !Path::new(stage).exists() {
                    let op = if Path::new(part).exists() {
                        Operation::Resume(part)
                    } else {
                        Operation::Start(&j.url, part, 100)
                    };
                    execute(op, &mut report)?;
                    // Only expose a fully verified native copy to the publishing step.
                    let scratch = tempfile::tempdir_in(&j.work)?;
                    let output = scratch.path().join("finished.mkv");
                    execute(
                        Operation::Finish(
                            part,
                            output.to_str().context("native path requires UTF-8")?,
                        ),
                        &mut report,
                    )?;
                    fs::hard_link(output, stage)?;
                }
            }
            Backend::YtDlp => {
                let archive = archive::configured()?;
                let (probe, jar) = extraction(&j.url, j.format.as_deref(), j.browser.as_deref())?;
                let data: Value =
                    serde_json::from_str(w.command(probe, "yt-dlp extraction failed")?.trim())
                        .context("invalid extraction result")?;
                let id = identity(&data)?;
                let old: Vec<String> =
                    serde_json::from_value(data["_old_archive_ids"].clone()).unwrap_or_default();
                ensure!(
                    j.identity.as_ref().is_none_or(|prev| prev == &id),
                    "media identity changed"
                );
                let doc = metadata::document(&data);
                metadata::save(&w.db.directory, j.id, &doc)?;
                log::note(&w.db.directory, j.id, "Read video metadata");
                w.db.transaction(true, |jobs| {
                    let at = jobs
                        .iter()
                        .position(|job| job.id == j.id)
                        .context("unknown job")?;
                    let mut job = jobs[at].clone();
                    let details = ["resolution", "vcodec", "acodec"]
                        .iter()
                        .filter_map(|k| data[k].as_str())
                        .filter(|s| !matches!(*s, "none" | "unknown"))
                        .map(|s| s.split('.').next().unwrap_or(s))
                        .collect::<Vec<_>>()
                        .join(" · ");
                    job.resolved_format = (!details.is_empty()).then_some(details);
                    job.duration = data["duration"].as_f64();
                    job.uploaded = data["upload_date"].as_str().map(String::from);
                    job.title = data["title"].as_str().map(String::from);
                    job.identity = Some(id.clone());
                    job.archive = archive.clone();
                    if job.unnamed
                        && let Some(title) = &job.title
                        && let Some(folder) = job.dest.parent()
                    {
                        job.dest = free_name(folder, title, jobs, Some(job.id));
                        job.unnamed = false;
                    }
                    jobs[at] = job;
                    Ok(())
                })?;
                if !j.again
                    && let Some(path) = archive
                    && archive::check(&path, &id, &old, false)
                        .context("cannot read configured archive")?
                {
                    return Ok(Archived);
                }
                let client = transfer::Client::new(&jar)?;
                let paths = transfer::download(&client, &data, w)?;
                w.running()?;
                let scratch = tempfile::tempdir_in(&j.work)?;
                let movie = scratch.path().join("finished.mkv");
                log::note(&w.db.directory, j.id, "Writing Matroska with Frontload");
                container::assemble(&paths, &movie, &doc, w)?;
                transfer::subtitles(&client, &data, &movie, w)?;
                w.running()?;
                metadata::write(&movie, &doc)?;
                fs::rename(movie, j.work.join("movie.mkv"))?;
            }
        }
        Ok(Running)
    }
}
impl Worker<'_> {
    pub(super) fn running(&self) -> Result<()> {
        self.db.job(self.job.id, false, |j| {
            ensure!(j.state == Running, "stopped");
            Ok(())
        })
    }
    fn command(&self, mut cmd: Command, error: &'static str) -> Result<String> {
        let id = self.job.id;
        let running = || self.db.job(id, false, |j| Ok(j.state == Running));
        ensure!(running()?, "stopped");
        cmd.stdin(Stdio::null())
            .stderr(Stdio::piped())
            .stdout(Stdio::piped())
            .process_group(0);
        let fd = self.lease.as_raw_fd();
        // Keep the runner lease alive in the child if the manager is killed.
        // SAFETY: only async-signal-safe fcntl is called before exec.
        unsafe {
            cmd.pre_exec(move || {
                if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn().context(error)?;
        let dir = self.db.directory.clone();
        let diagnostics = drain(child.stderr.take().unwrap(), {
            let dir = dir.clone();
            move |line| log::record(&dir, id, line)
        });
        let stdout = child.stdout.take().unwrap();
        let reader = thread::spawn(move || -> Result<String> {
            let mut output = String::new();
            for line in BufReader::new(stdout).lines() {
                let line = line?;
                if !is_data(&line) {
                    log::record(&dir, id, &line);
                } else {
                    ensure!(
                        output.len() + line.len() < 64 * 1024 * 1024,
                        "excessive command output"
                    );
                    output.push_str(&line);
                    output.push('\n');
                }
            }
            Ok(output)
        });
        let result = (|| -> Result<()> {
            loop {
                if let Some(status) = child.try_wait()? {
                    ensure!(status.success(), "{error} ({status})");
                    return Ok(());
                }
                ensure!(running()?, "stopped");
                thread::sleep(Duration::from_millis(150));
            }
        })();
        if result.is_err() && child.try_wait()?.is_none() {
            // SAFETY: the unreaped child is leader of its own process group.
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            child.wait()?;
        }
        let output = reader
            .join()
            .map_err(|_| anyhow::anyhow!("output reader failed"))?;
        let errors = diagnostics.join().unwrap_or_default();
        if result.is_err()
            && let Some(msg) = reason(&errors)
        {
            anyhow::bail!("{msg}")
        }
        result?;
        output
    }
}

// Never persist raw output. It can contain signed URLs or local account details.
// `log::clean` decides what a job's log may keep.
fn reason(text: &str) -> Option<&'static str> {
    let s = text.to_ascii_lowercase();
    if s.contains("guest page") || s.contains("login required") || s.contains("sign in to") {
        Some("Site requires sign-in. Refresh Cookie Jar from the signed-in page, then retry.")
    } else if s.contains("does not appear to have access") {
        Some("This account does not have access to the full video.")
    } else if s.contains("http error 403") {
        Some("Server refused access (HTTP 403). Check sign-in and network access.")
    } else if s.contains("unsupported url") {
        Some("yt-dlp does not support this URL.")
    } else if s.contains("operation not permitted") && s.contains("cookie") {
        Some(
            "macOS blocked access to Safari's sign-ins. Allow this app under Full Disk Access, or choose another browser.",
        )
    } else if s.contains("cookie") && s.contains("error") {
        Some("Could not load cookies. Check the selected profile or cookie file.")
    } else {
        None
    }
}
#[test]
fn safe_diagnostics() {
    let hint = reason("ERROR: guest page https://example.org/?token=private").unwrap();
    assert!(hint.contains("sign-in") && !hint.contains("private"));
}
