//! A cleaned, private log for each job. yt-dlp's output can carry signed links,
//! cookies and account details, so every line passes `clean` before it is kept.
use super::*;
use std::{
    io::{BufRead, BufReader},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    time::{SystemTime, UNIX_EPOCH},
};

/// Logs stop growing here. A normal download writes about a kilobyte.
const LIMIT: u64 = 256 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct LogLine {
    /// Seconds since 1970.
    pub at: u64,
    pub text: String,
}
impl LogLine {
    pub fn now(text: impl Into<String>) -> Self {
        Self {
            at: now(),
            text: text.into(),
        }
    }
    pub fn is_error(&self) -> bool {
        self.text.starts_with("ERROR")
    }
}
pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
fn path(dir: &Path, id: u64) -> PathBuf {
    dir.join("logs").join(id.to_string())
}
/// Keep one of the manager's own lines. A log that cannot be written never
/// stops a download.
pub(super) fn note(dir: &Path, id: u64, text: &str) {
    let _ = append(dir, id, text);
}
/// Clean one line of yt-dlp's output and keep what is left.
pub(super) fn record(dir: &Path, id: u64, raw: &str) {
    if let Some(text) = clean(raw) {
        note(dir, id, &text);
    }
}
fn append(dir: &Path, id: u64, text: &str) -> Result<()> {
    let path = path(dir, id);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path.parent().context("missing parent")?)?;
    let mut file = File::options()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    if file.metadata()?.len() < LIMIT {
        // One write, so lines from both output streams stay whole.
        file.write_all(format!("{}\t{text}\n", now()).as_bytes())?;
    }
    Ok(())
}
pub(super) fn forget(dir: &Path, id: u64) {
    let _ = fs::remove_file(path(dir, id));
}
pub(super) fn read(dir: &Path, id: u64) -> Result<Vec<LogLine>> {
    let file = match File::open(path(dir, id)) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.into()),
    };
    let mut lines = vec![];
    for line in BufReader::new(file).lines() {
        if let Some((at, text)) = line?.split_once('\t')
            && let Ok(at) = at.parse()
        {
            lines.push(LogLine {
                at,
                text: text.into(),
            });
        }
    }
    Ok(lines)
}

/// What may be kept of a line: no links, link parameters, cookies, tokens,
/// account names, media IDs or home folder.
pub(super) fn clean(raw: &str) -> Option<String> {
    let text: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let text = text.trim();
    let (error, text) = match text.strip_prefix("ERROR:") {
        Some(rest) => (true, rest.trim()),
        None => (false, text),
    };
    // yt-dlp appends exception details and command-line advice to its reasons.
    let text = [
        "(caused by",
        "; please report",
        ". See ",
        ". Use --",
        " Use --",
    ]
    .iter()
    .filter_map(|cut| text.find(cut))
    .min()
    .map_or(text, |at| &text[..at])
    .trim();
    if text.is_empty() {
        return None;
    }
    // "[site] <media ID>: message". Some sites take the ID from the link.
    let text = match text.strip_prefix('[').and_then(|t| t.split_once("] ")) {
        Some((tag, rest)) => {
            let own = matches!(tag, "download" | "Merger" | "Metadata" | "VideoRemuxer");
            let rest = match rest.split_once(": ") {
                _ if rest.starts_with("Extracting URL") => "Reading the link",
                Some((id, message)) if !own && !id.contains(' ') => message,
                _ => rest,
            };
            format!("[{tag}] {rest}")
        }
        None => text.to_string(),
    };
    let lower = text.to_ascii_lowercase();
    const PRIVATE: [&str; 9] = [
        "cookie:",
        "authorization",
        "password",
        "token",
        "secret",
        "username",
        "logged in as",
        "logging in as",
        "netrc",
    ];
    if PRIVATE.iter().any(|word| lower.contains(word)) {
        return error.then(|| "ERROR: Details hidden, they may be private".into());
    }
    let text = match env::var("HOME") {
        Ok(home) if home.len() > 1 => text.replace(&home, "~"),
        _ => text,
    };
    let hidden = |word: &str| {
        word.contains("://")
            || (word.contains('@') && word.contains('.'))
            || (word.contains('=') && word.contains(['?', '&']))
            || (word.len() >= 40 && !word.contains('/'))
    };
    let mut text: String = text
        .split_whitespace()
        .map(|word| if hidden(word) { "(hidden)" } else { word })
        .collect::<Vec<_>>()
        .join(" ");
    if let Some((at, _)) = text.char_indices().nth(300) {
        text.truncate(at);
        text.push('…');
    }
    Some(if error {
        format!("ERROR: {text}")
    } else {
        text
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_details_never_reach_the_log() {
        for (raw, kept) in [
            (
                "[youtube] Extracting URL: https://example.org/watch?v=abc&token=s3cret",
                Some("[youtube] Reading the link"),
            ),
            (
                "[youtube] abc123: Downloading webpage",
                Some("[youtube] Downloading webpage"),
            ),
            (
                "[generic] none?sig=s3cret: Downloading webpage",
                Some("[generic] Downloading webpage"),
            ),
            (
                "[download] Destination: movie.f137.mp4",
                Some("[download] Destination: movie.f137.mp4"),
            ),
            (
                "ERROR: [vimeo] 12: Only for registered users. Use --cookies, see https://x.org/a",
                Some("ERROR: [vimeo] Only for registered users"),
            ),
            (
                "ERROR: [generic] a?b=c: HTTP Error 404: Not Found (caused by <HTTPError https://x/>)",
                Some("ERROR: [generic] HTTP Error 404: Not Found"),
            ),
            (
                "[hls] Trying https://cdn.example.org/x?Signature=s3cret now",
                Some("[hls] Trying (hidden) now"),
            ),
            (
                "[site] Welcome person@example.org",
                Some("[site] Welcome (hidden)"),
            ),
            ("[site] Logging in as s3cret", None),
            ("Cookie: session=s3cret", None),
            (
                "ERROR: bad token s3cret",
                Some("ERROR: Details hidden, they may be private"),
            ),
            ("   ", None),
        ] {
            assert_eq!(clean(raw).as_deref(), kept, "{raw}");
        }
        let home = env::var("HOME").unwrap();
        assert_eq!(
            clean(&format!("[Merger] Merging into \"{home}/a.mkv\"")).unwrap(),
            "[Merger] Merging into \"~/a.mkv\""
        );
    }

    #[test]
    fn lines_survive_and_stay_private() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        assert_eq!(read(dir.path(), 7)?, []);
        record(dir.path(), 7, "[info] abc: Downloading 1 format(s): 22");
        note(dir.path(), 7, "Paused");
        let lines = read(dir.path(), 7)?;
        let text: Vec<_> = lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(text, ["[info] Downloading 1 format(s): 22", "Paused"]);
        assert!(lines[0].at > 0 && !lines[0].is_error());
        let mode = fs::metadata(path(dir.path(), 7))?.permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        Ok(())
    }
}
