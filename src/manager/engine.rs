use super::*;
use serde_json::Value;
use std::{
    io::{BufRead, BufReader},
    os::unix::{fs::MetadataExt, io::AsRawFd, process::CommandExt},
    process::{Command, Stdio},
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub enum Backend {
    YtDlp,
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
                let mut verify = Command::new("ffprobe");
                verify
                    .args([
                        "-v",
                        "error",
                        "-show_entries",
                        "stream=codec_type",
                        "-of",
                        "csv=p=0",
                    ])
                    .arg(&stage);
                let streams = w.command(verify, "output verification failed")?;
                ensure!(
                    streams.lines().any(|s| matches!(s, "video" | "audio")),
                    "output lacks media"
                );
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
const META: &str = "%(.{id,extractor_key,title,_old_archive_ids,format_id,duration,upload_date,resolution,vcodec,acodec})j";
/// Source details written as movie tags, besides yt-dlp's standard set. Each field
/// falls back to empty, which matches nothing, so a missing one leaves no tag.
const TAGS: [&str; 11] = [
    "%(webpage_url|)s:(?P<meta_comment>.+)",
    "%(webpage_url|)s:(?P<meta_purl>.+)",
    "%(webpage_url|)s:(?P<meta_source_url>.+)",
    "%(extractor|)s:(?P<meta_yt_dlp_extractor>.+)",
    "%(id|)s:(?P<meta_yt_dlp_id>.+)",
    "%(display_id|)s:(?P<meta_yt_dlp_slug>.+)",
    "%(tags|)l:(?P<meta_keywords>.+)",
    "%(cast,uploader|)l:(?P<meta_actors>.+)",
    "%(channel,uploader|)s:(?P<meta_album_artist>.+)",
    "%(channel,uploader|)s:(?P<meta_album>.+)",
    "%(upload_date>%Y-%m-%d|)s:(?P<meta_date>.+)",
];
pub(super) fn inspect(
    url: &str,
    artwork: Option<&Path>,
    log: &mut dyn FnMut(LogLine),
) -> Result<Inspection> {
    let mut cmd = ytdlp();
    let jar = archive::cookie_jar()?;
    if let Some(file) = &jar {
        cmd.arg("--cookies").arg(file.path());
    }
    if let Some(dir) = artwork {
        cmd.current_dir(dir).args([
            "--no-simulate",
            "--skip-download",
            "--write-thumbnail",
            "--output",
            "cover.%(ext)s",
        ]);
    } else {
        cmd.arg("--simulate");
    }
    let mut child = cmd
        .args([
            "--no-quiet",
            "--print",
            META,
            "--print",
            "%(formats.:.{format_id,ext,width,height,acodec,vcodec,fps,filesize,filesize_approx,has_drm})j",
            "--",
            url,
        ])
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
    let mut lines = found.iter();
    Ok(Inspection {
        metadata: serde_json::from_str(lines.next().context("missing metadata")?)?,
        formats: serde_json::from_str(lines.next().context("missing formats")?)?,
    })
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
                ensure!(
                    frontload::check(Path::new(stage))?.ok(),
                    "native output verification failed"
                );
            }
            Backend::YtDlp => {
                // yt-dlp writes back on exit. Keep concurrent jobs off the shared original.
                // Without an explicit choice, use the jar yt-dlp itself would use.
                let jar = match j.browser.as_deref() {
                    None => archive::cookie_jar()?,
                    Some("configured-jar") => Some(
                        archive::cookie_jar()?.context("No --cookies file configured in yt-dlp")?,
                    ),
                    Some(_) => None,
                };
                let base = || {
                    let mut c = ytdlp();
                    if let Some(f) = &j.format {
                        c.arg("-f").arg(f);
                    }
                    if let Some(file) = &jar {
                        c.arg("--cookies").arg(file.path());
                    } else if let Some(b) = j.browser.as_deref().filter(|b| *b != "off") {
                        c.arg("--cookies-from-browser").arg(b);
                    }
                    c
                };
                let archive = archive::configured()?;
                let mut probe = base();
                probe.args(["--no-quiet", "--simulate", "--print", META, "--", &j.url]);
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
                let mut cmd = base();
                cmd.arg("--embed-metadata").args([
                    "--postprocessor-args",
                    // MP4 header labels ffmpeg would otherwise carry into the MKV.
                    "Metadata+ffmpeg_o:-metadata major_brand= -metadata minor_version= -metadata compatible_brands=",
                ]);
                for tag in TAGS {
                    cmd.args(["--parse-metadata", tag]);
                }
                cmd.current_dir(&j.work).args([
                    "--no-quiet", "--continue", "--no-overwrites", "--no-simulate",
                    // Fail rather than publish a movie with a missing segment.
                    "--concurrent-fragments", "4", "--fragment-retries", "20",
                    "--abort-on-unavailable-fragments",
                    "--merge-output-format", "mkv", "--remux-video", "mkv",
                    "--embed-subs", "--sub-langs", "en.*,-live_chat",
                    "--output", "movie.%(ext)s", "--newline", "--progress",
                    "--progress-delta", "0.5", "--progress-template",
                    "download:PROGRESS %(progress.downloaded_bytes)s %(progress.total_bytes)s %(progress.speed)s %(progress.eta)s",
                    "--print", "after_move:%(.{id,extractor_key})j", "--", &j.url,
                ]);
                let final_info = w.command(cmd, "yt-dlp download or remux failed")?;
                let final_data: Value =
                    serde_json::from_str(final_info.trim()).context("missing yt-dlp completion")?;
                ensure!(identity(&final_data)? == id, "download identity changed");
            }
        }
        Ok(Running)
    }
}
impl Worker<'_> {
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
        let (dir, chatty) = (self.db.directory.clone(), cmd.get_program() == "yt-dlp");
        let diagnostics = drain(child.stderr.take().unwrap(), {
            let dir = dir.clone();
            move |line| {
                if chatty {
                    log::record(&dir, id, line)
                }
            }
        });
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let reader = thread::spawn(move || -> Result<String> {
            let mut output = String::new();
            for line in BufReader::new(stdout).lines() {
                let line = line?;
                if let Some(progress) = line.strip_prefix("PROGRESS ") {
                    let _ = tx.send(progress.to_owned());
                } else if chatty && !is_data(&line) {
                    log::record(&dir, id, &line);
                } else {
                    ensure!(
                        output.len() + line.len() < 1024 * 1024,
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
                if let Some(p) = rx.try_iter().last() {
                    self.db.job(id, true, |j| {
                        j.progress = Some(p);
                        Ok(())
                    })?;
                }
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
