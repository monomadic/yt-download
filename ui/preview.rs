//! Reading a link before it is queued, and the artwork shown beside a download.
use anyhow::{Context, Result, ensure};
use figleaf::Image;
use serde_json::Value;
use std::{path::Path, process::Command};
use yt_download::{Inspection, LogLine, Manager};

/// The size of a queue thumbnail, which is cropped, and the most the preview's
/// picture may have, which keeps its own proportions.
const SMALL: [u32; 2] = [320, 180];
const LARGE: [u32; 2] = [1280, 720];

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub label: String,
    /// yt-dlp's format selector. None lets yt-dlp choose.
    pub selector: Option<String>,
    pub bytes: Option<u64>,
}
#[derive(Clone, Default)]
pub struct Draft {
    pub title: String,
    pub duration: Option<f64>,
    pub options: Vec<Choice>,
    pub thumbnail: Option<Image>,
    pub picture: Option<Image>,
}
impl Choice {
    /// The part of the label that other videos share: "1080p" of "1080p H.264".
    pub fn quality(&self) -> &str {
        match self.label.split(' ').next() {
            Some(size) if size.ends_with('p') => size,
            _ => &self.label,
        }
    }
}
/// A codec's usual name, from yt-dlp's identifier.
pub fn codec(id: &str) -> &str {
    match id.split('.').next().unwrap_or("") {
        "avc1" | "avc3" | "h264" => "H.264",
        "hev1" | "hvc1" | "hevc" | "h265" => "HEVC",
        "vp9" | "vp09" => "VP9",
        "vp8" | "vp08" => "VP8",
        "av01" | "av1" => "AV1",
        other => other,
    }
}
impl Draft {
    /// One choice for each resolution, best first, then the best audio alone.
    pub fn from_info(info: Inspection) -> Self {
        let formats = info
            .formats
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let id = |f: &Value| {
            f["format_id"]
                .as_str()
                .filter(|id| {
                    !id.is_empty()
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                        && f["has_drm"] != true
                })
                .map(str::to_owned)
        };
        let bytes = |f: &Value| {
            f["filesize"]
                .as_f64()
                .or_else(|| f["filesize_approx"].as_f64())
                .map(|n| n as u64)
        };
        // yt-dlp lists formats from worst to best.
        let audio = formats.iter().rev().find(|f| {
            f["vcodec"] == "none"
                && f["acodec"].as_str().is_some_and(|s| s != "none")
                && id(f).is_some()
        });
        let mut options: Vec<Choice> = vec![];
        for f in formats.iter().rev() {
            let Some(id) = id(f) else { continue };
            if f["vcodec"] == "none" {
                continue;
            }
            let size = f["height"]
                .as_u64()
                .map_or("Original".into(), |n| format!("{n}p"));
            if options
                .iter()
                .any(|o| o.label.split(' ').next() == Some(&size))
            {
                continue;
            }
            let silent = f["acodec"] == "none";
            let label = match (codec(f["vcodec"].as_str().unwrap_or("")), silent, audio) {
                (_, true, None) => format!("{size} without sound"),
                ("", ..) => size,
                (codec, ..) => format!("{size} {codec}"),
            };
            let (selector, bytes) = match audio.filter(|_| silent) {
                Some(a) => (
                    format!("{id}+ba"),
                    bytes(f).map(|n| n + bytes(a).unwrap_or(0)),
                ),
                None => (id, bytes(f)),
            };
            options.push(Choice {
                label,
                selector: Some(selector),
                bytes,
            });
        }
        if let Some(a) = audio {
            options.push(Choice {
                label: "Audio only".into(),
                selector: id(a),
                bytes: bytes(a),
            });
        }
        if options.is_empty() {
            options.push(Choice {
                label: "Best available".into(),
                selector: None,
                bytes: None,
            });
        }
        Self {
            title: info.metadata["title"].as_str().unwrap_or("Untitled").into(),
            duration: info.metadata["duration"].as_f64(),
            options,
            thumbnail: None,
            picture: None,
        }
    }
    /// The choice matching the format used last time, or the best one.
    pub fn preferred(&self, last: Option<&str>) -> usize {
        let size = |label: &str| label.split(' ').next().map(str::to_owned);
        last.and_then(|last| {
            self.options
                .iter()
                .position(|o| size(&o.label) == size(last))
        })
        .unwrap_or(0)
    }
    /// The choice of this quality, or else the closest: the next one down, then
    /// the next one up.
    pub fn closest(&self, quality: &str) -> usize {
        let height = |label: &str| -> Option<u32> {
            label.split(' ').next()?.strip_suffix('p')?.parse().ok()
        };
        let Some(want) = height(quality) else {
            return self.preferred(Some(quality));
        };
        let known = || {
            let all = self.options.iter().enumerate();
            all.filter_map(|(i, o)| Some((height(&o.label)?, i)))
        };
        let below = known().filter(|(h, _)| *h <= want).max_by_key(|(h, _)| *h);
        below
            .or_else(|| known().min_by_key(|(h, _)| *h))
            .map_or(0, |(_, i)| i)
    }
    pub fn read(url: String, log: &mut dyn FnMut(LogLine)) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let info = match yt_download::inspect_with_log(&url, dir.path(), log) {
            Ok(info) => info,
            // A site's artwork may be broken when the video is fine.
            Err(e) => yt_download::inspect(&url).map_err(|_| e)?,
        };
        let mut draft = Self::from_info(info);
        for file in std::fs::read_dir(dir.path())?.flatten() {
            draft.picture = decode(&file.path(), None, LARGE, false);
            draft.thumbnail = decode(&file.path(), None, SMALL, true);
            if draft.picture.is_some() {
                break;
            }
        }
        Ok(draft)
    }
}
/// The link on the clipboard.
pub fn clipboard() -> Result<String> {
    let input = Command::new("pbpaste").output()?;
    let url = String::from_utf8(input.stdout)?.trim().to_owned();
    ensure!(
        !url.contains(['\n', '\r'])
            && url::Url::parse(&url).is_ok_and(|u| matches!(u.scheme(), "http" | "https")),
        "Copy one video link first, then add it."
    );
    Ok(url)
}
fn ffmpeg() -> Command {
    let mut c = Command::new("ffmpeg");
    c.stdin(std::process::Stdio::null());
    c.args([
        "-nostdin",
        "-v",
        "error",
        "-protocol_whitelist",
        "file,pipe",
    ]);
    c
}
/// Decode a picture, or the frame a number of seconds into a movie, to fill a
/// size or to fit within it.
fn decode(path: &Path, seconds: Option<f64>, [w, h]: [u32; 2], fill: bool) -> Option<Image> {
    let mut cmd = ffmpeg();
    match seconds {
        Some(at) => cmd.args(["-ss", &at.to_string()]),
        None => cmd.args(["-f", "image2", "-pattern_type", "none"]),
    };
    // Some movies are stored with pixels that are not square.
    let square = "scale=max(1\\,round(iw*sar)):ih,setsar=1";
    let scale = match fill {
        true => format!("{square},scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h}"),
        false => format!("{square},scale={w}:{h}:force_original_aspect_ratio=decrease"),
    };
    let output = cmd
        .arg("-i")
        .arg(path)
        .args(["-frames:v", "1", "-vf", &scale])
        .args([
            "-pix_fmt",
            "rgba",
            "-c:v",
            "pam",
            "-f",
            "image2pipe",
            "pipe:1",
        ])
        .output()
        .ok()?;
    pam(&output.stdout)
}
/// Read ffmpeg's PAM, which unlike raw video says how large the picture is.
fn pam(data: &[u8]) -> Option<Image> {
    let end = b"ENDHDR\n";
    let at = data.windows(end.len()).position(|w| w == end)?;
    let header = std::str::from_utf8(&data[..at]).ok()?;
    let field = |name: &str| {
        let line = header.lines().find_map(|l| l.strip_prefix(name))?;
        line.trim().parse().ok()
    };
    let size = [field("WIDTH ")?, field("HEIGHT ")?];
    image(size, data[at + end.len()..].to_vec())
}
fn image(size: [u32; 2], data: Vec<u8>) -> Option<Image> {
    (data.len() == (size[0] * size[1] * 4) as usize).then(|| Image::new(size, data))
}
pub fn thumbnail(manager: &Manager, id: u64) -> Option<Image> {
    let path = manager.artwork_dir().join(id.to_string());
    if path.metadata().ok()?.len() != u64::from(SMALL[0] * SMALL[1] * 4) {
        return None;
    }
    image(SMALL, std::fs::read(path).ok()?)
}
/// The large picture, or None if only the thumbnail was kept.
pub fn picture(manager: &Manager, id: u64) -> Option<Image> {
    let path = manager.artwork_dir().join(format!("{id}.jpg"));
    path.is_file()
        .then(|| decode(&path, None, LARGE, false))
        .flatten()
}
pub fn save(manager: &Manager, id: u64, thumbnail: &Image, picture: &Image) -> Result<()> {
    use std::io::Write;
    let dir = manager.artwork_dir();
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(id.to_string()), thumbnail.rgba.as_ref())?;
    let [w, h] = picture.size;
    let mut child = ffmpeg()
        .args(["-f", "rawvideo", "-pix_fmt", "rgba"])
        .args(["-s", &format!("{w}x{h}"), "-i", "pipe:0"])
        .args(["-frames:v", "1", "-q:v", "3", "-y"])
        .arg(dir.join(format!("{id}.jpg")))
        .stdin(std::process::Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .context("no input")?
        .write_all(&picture.rgba)?;
    ensure!(child.wait()?.success(), "Could not keep the picture");
    Ok(())
}
/// Take artwork from a finished movie whose source gave none.
pub fn from_movie(manager: &Manager, id: u64, movie: &Path, duration: Option<f64>) -> bool {
    let at = duration.map_or(5., |d| (d * 0.1).min(60.));
    let frame = |at| {
        let large = decode(movie, Some(at), LARGE, false)?;
        Some((decode(movie, Some(at), SMALL, true)?, large))
    };
    frame(at)
        .or_else(|| frame(0.))
        .is_some_and(|(small, large)| save(manager, id, &small, &large).is_ok())
}

#[test]
fn format_choices() {
    let draft = Draft::from_info(Inspection {
        metadata: Value::Null,
        formats: serde_json::json!([
 {"format_id":"139","acodec":"aac","vcodec":"none","filesize":3},
 {"format_id":"140","acodec":"aac","vcodec":"none","filesize":6},
 {"format_id":"22","height":720,"acodec":"aac","vcodec":"avc1.64","filesize_approx":300.5},
 {"format_id":"136","height":1080,"acodec":"none","vcodec":"vp9"},
 {"format_id":"137","height":1080,"acodec":"none","vcodec":"avc1.64","filesize":600},
 {"format_id":"bad/selector","height":1440},{"format_id":"125","height":4320,"has_drm":true}]),
    });
    let found: Vec<_> = draft
        .options
        .iter()
        .map(|o| (o.label.as_str(), o.selector.as_deref(), o.bytes))
        .collect();
    assert_eq!(
        found,
        [
            ("1080p H.264", Some("137+ba"), Some(606)),
            ("720p H.264", Some("22"), Some(300)),
            ("Audio only", Some("140"), Some(6)),
        ]
    );
    assert_eq!(draft.preferred(Some("720p VP9")), 1);
    assert_eq!(draft.preferred(Some("Audio only")), 2);
    assert_eq!(draft.preferred(Some("480p H.264")), 0);
    let closest = ["1080p", "1440p", "900p", "480p", "Audio only", "Original"];
    assert_eq!(closest.map(|q| draft.closest(q)), [0, 0, 1, 1, 2, 0]);
    let none = Inspection {
        metadata: Value::Null,
        formats: Value::Null,
    };
    let draft = Draft::from_info(none);
    assert_eq!(draft.options[0].selector, None);
}

#[test]
#[ignore = "run via tests/preview.py"]
fn local_preview() -> Result<()> {
    let base = std::env::var("PREVIEW_TEST_URL")?;
    let mut log = vec![];
    let draft = Draft::read(format!("{base}/index.html"), &mut |l| log.push(l.text))?;
    let (small, large) = (draft.thumbnail.unwrap(), draft.picture.unwrap());
    assert!(!draft.options.is_empty() && !log.is_empty(), "{log:?}");
    assert!(!log.iter().any(|l| l.contains("://")), "{log:?}");
    let root = tempfile::tempdir()?;
    let manager = Manager::open(root.path())?;
    save(&manager, 1, &small, &large)?;
    assert_eq!(thumbnail(&manager, 1), Some(small));
    assert_eq!(picture(&manager, 1).unwrap().size, LARGE);
    let plain = Draft::read(format!("{base}/video.mp4"), &mut |_| {})?;
    assert!(plain.picture.is_none() && !plain.options.is_empty());
    let movie = std::path::PathBuf::from(std::env::var("PREVIEW_TEST_MOVIE")?);
    assert!(from_movie(&manager, 2, &movie, None));
    assert!(thumbnail(&manager, 2).is_some() && picture(&manager, 2).is_some());
    // A tall picture stays whole, and so does one with pixels twice as wide.
    for (id, name, size) in [(3, "tall", [405, 720]), (4, "wide", [1280, 360])] {
        assert!(from_movie(
            &manager,
            id,
            &movie.with_file_name(format!("{name}.mp4")),
            None
        ));
        assert_eq!(picture(&manager, id).unwrap().size, size);
        assert_eq!(thumbnail(&manager, id).unwrap().size, SMALL);
    }
    Ok(())
}
