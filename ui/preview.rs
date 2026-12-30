use anyhow::{Result, ensure};
use serde_json::Value;
use std::{path::Path, process::Command};
use yt_download::{Inspection, Manager};

#[derive(Clone, Default)]
pub struct Draft {
    pub url: String,
    pub title: String,
    pub options: Vec<(String, Option<String>)>,
    pub image: Option<figleaf::Image>,
}
impl Draft {
    pub fn from_info(url: String, info: Inspection) -> Self {
        let mut options = vec![("Best available".into(), None)];
        let formats = info
            .formats
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let audio =
            |v: &Value| v["acodec"].as_str().is_some_and(|s| s != "none") && v["vcodec"] == "none";
        let has_audio = formats.iter().any(audio);
        for f in formats.iter().rev() {
            let Some(id) = f["format_id"].as_str() else {
                continue;
            };
            if id.is_empty()
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                || f["has_drm"] == true
            {
                continue;
            }
            let ext = f["ext"].as_str().unwrap_or("");
            let (label, selector) = if audio(f) {
                (format!("Audio only   ·   {ext}   ·   {id}"), id.to_owned())
            } else {
                let resolution = f["height"]
                    .as_u64()
                    .map(|n| format!("{n}p"))
                    .unwrap_or_else(|| "Original".into());
                let separate = f["acodec"] == "none";
                let suffix = if separate && has_audio {
                    " + audio"
                } else if separate {
                    " only"
                } else {
                    ""
                };
                let codec = f["vcodec"]
                    .as_str()
                    .unwrap_or("")
                    .split('.')
                    .next()
                    .unwrap_or("");
                (
                    format!("{resolution}{suffix}   ·   {ext} {codec}   ·   {id}"),
                    if separate && has_audio {
                        format!("{id}+ba")
                    } else {
                        id.to_owned()
                    },
                )
            };
            options.push((label, Some(selector)));
        }
        Self {
            url,
            title: info.metadata["title"].as_str().unwrap_or("Untitled").into(),
            options,
            image: None,
        }
    }
    pub fn load() -> Result<Self> {
        let input = Command::new("pbpaste").output()?;
        let url = String::from_utf8(input.stdout)?.trim().to_owned();
        ensure!(
            !url.contains(['\n', '\r'])
                && url::Url::parse(&url).is_ok_and(|u| matches!(u.scheme(), "http" | "https")),
            "Copy one video URL first."
        );
        Self::for_url(url)
    }
    fn for_url(url: String) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let info = yt_download::inspect_with_artwork(&url, dir.path())
            .or_else(|_| yt_download::inspect(&url))?;
        let mut draft = Self::from_info(url, info);
        draft.image = std::fs::read_dir(dir.path())?
            .flatten()
            .find_map(|e| decode(&e.path()));
        Ok(draft)
    }
}
fn decode(path: &Path) -> Option<figleaf::Image> {
    let output = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-f",
            "image2",
            "-pattern_type",
            "none",
            "-i",
        ])
        .arg(path)
        .args([
            "-frames:v",
            "1",
            "-vf",
            "scale=320:180:force_original_aspect_ratio=increase,crop=320:180",
            "-pix_fmt",
            "rgba",
            "-f",
            "rawvideo",
            "-",
        ])
        .output()
        .ok()?;
    image(output.stdout)
}
fn image(data: Vec<u8>) -> Option<figleaf::Image> {
    (data.len() == 320 * 180 * 4).then(|| figleaf::Image::new([320, 180], data))
}
pub fn cached(manager: &Manager, id: u64) -> Option<figleaf::Image> {
    let path = manager.artwork_dir().join(id.to_string());
    if path.metadata().ok()?.len() != 320 * 180 * 4 {
        return None;
    }
    image(std::fs::read(path).ok()?)
}
pub fn save(manager: &Manager, id: u64, img: &figleaf::Image) -> Result<()> {
    let dir = manager.artwork_dir();
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(id.to_string()), img.rgba.as_ref())?;
    Ok(())
}

#[test]
fn format_choices() {
    let draft = Draft::from_info(
        String::new(),
        Inspection {
            metadata: Value::Null,
            formats: serde_json::json!([
 {"format_id":"140","acodec":"aac","vcodec":"none"},
 {"format_id":"137","acodec":"none","vcodec":"h264"},
 {"format_id":"22","acodec":"aac","vcodec":"h264"},
 {"format_id":"bad/selector"},{"format_id":"125","has_drm":true}]),
        },
    );
    assert_eq!(
        draft
            .options
            .iter()
            .map(|o| o.1.as_deref())
            .collect::<Vec<_>>(),
        [None, Some("22"), Some("137+ba"), Some("140")]
    );
}

#[test]
#[ignore = "run via tests/preview.py"]
fn local_preview() -> Result<()> {
    let base = std::env::var("PREVIEW_TEST_URL")?;
    let draft = Draft::for_url(format!("{base}/index.html"))?;
    assert!(
        draft.image.is_some() && draft.options.len() >= 2,
        "{:?}",
        draft.options
    );
    let root = tempfile::tempdir()?;
    let manager = Manager::open(root.path())?;
    save(&manager, 1, draft.image.as_ref().unwrap())?;
    assert_eq!(cached(&manager, 1), draft.image);
    let plain = Draft::for_url(format!("{base}/video.mp4"))?;
    assert!(plain.image.is_none() && plain.options.len() >= 2);
    Ok(())
}
