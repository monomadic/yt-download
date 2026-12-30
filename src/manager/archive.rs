use super::*;
use std::{
    io::{BufRead, BufReader},
    process::Command,
};

/// Only the requested path setting crosses the configuration boundary. In particular,
/// user output templates, postprocessors and exec hooks never control a job.
pub(super) fn configured() -> Result<Option<PathBuf>> {
    if let Some(p) = env::var_os("YT_DOWNLOAD_ARCHIVE") {
        return if p.is_empty() {
            Ok(None)
        } else {
            Ok(Some(std::path::absolute(p)?))
        };
    }
    setting("download_archive")
}

/// A private copy of the jar set by yt-dlp's `--cookies`, or None without one.
pub(super) fn cookie_jar() -> Result<Option<tempfile::NamedTempFile>> {
    let Some(source) = setting("cookiefile")? else {
        return Ok(None);
    };
    let mut private = tempfile::NamedTempFile::new()?;
    let mut file = File::open(source).context("Cannot open the configured cookie jar")?;
    ensure!(file.metadata()?.is_file(), "Expected a regular cookie file");
    std::io::copy(&mut file, &mut private)?;
    private.flush()?;
    Ok(Some(private))
}

fn setting(key: &str) -> Result<Option<PathBuf>> {
    let python = env::var_os("YT_DOWNLOAD_PYTHON")
        .map(PathBuf::from)
        .or_else(|| {
            let script = env::split_paths(&env::var_os("PATH")?)
                .map(|p| p.join("yt-dlp"))
                .find(|p| p.is_file())?;
            let mut line = String::new();
            use std::io::Read;
            BufReader::new(File::open(script).ok()?.take(512))
                .read_line(&mut line)
                .ok()?;
            let p = PathBuf::from(line.trim().strip_prefix("#!")?);
            (p.is_absolute() && p.file_name()?.to_str()?.starts_with("python")).then_some(p)
        })
        .unwrap_or_else(|| "python3".into());
    let out = Command::new(python)
        .args([
            "-I",
            "-c",
            // yt-dlp expands ~ in some path options only when it opens them.
            r#"import json, sys, yt_dlp
key=sys.argv.pop()
path=yt_dlp.parse_options().ydl_opts.get(key)
print(json.dumps(path and yt_dlp.utils.expand_path(path)))"#,
            key,
        ])
        .output()?;
    ensure!(
        out.status.success(),
        "yt-dlp configuration unavailable. Check that yt-dlp is installed, or set YT_DOWNLOAD_PYTHON."
    );
    let path: Option<PathBuf> = serde_json::from_slice(&out.stdout)?;
    Ok(path.map(std::path::absolute).transpose()?)
}

pub(super) fn check(path: &Path, id: &str, old: &[String], append: bool) -> Result<bool> {
    let mut options = File::options();
    options.read(true);
    if append {
        options.create(true).append(true);
    }
    let mut file = match options.open(path) {
        Ok(f) => f,
        Err(e) if !append && e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    if append {
        file.try_lock()?
    } else {
        file.try_lock_shared()?
    }
    let mut line = String::new();
    let mut reader = BufReader::new(&file);
    let mut newline = false;
    while reader.read_line(&mut line)? > 0 {
        if line.trim() == id || old.iter().any(|v| v == line.trim()) {
            return Ok(true);
        }
        newline = !line.ends_with('\n');
        line.clear();
    }
    if append {
        if newline {
            file.write_all(b"\n")?
        }
        writeln!(file, "{id}")?;
        file.sync_all()?;
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_additions_and_legacy_ids_are_visible() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("archive");
        assert!(!check(&path, "new 123", &[], false)?);
        fs::write(&path, "old 123")?;
        assert!(check(&path, "new 123", &["old 123".into()], false)?);
        assert!(!check(&path, "new 456", &[], true)?);
        assert!(check(&path, "new 456", &[], true)?);
        assert_eq!(fs::read_to_string(path)?, "old 123\nnew 456\n");
        Ok(())
    }
}
