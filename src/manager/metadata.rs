//! One public metadata document for the inspector and the Matroska file.
//! yt-dlp's extraction result also includes private transport instructions.
use super::*;
use frontload::{
    chapters::{Chapters, Mark},
    edit::{Changes, Matroska},
    tags::{Change, Scope, System, Value as Tag},
};
use serde_json::Value;

fn public_page(s: &str) -> Option<String> {
    let mut url = url::Url::parse(s).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    // Preserve public watch identifiers, never signatures or tracking parameters.
    let ids: Vec<_> = url
        .query_pairs()
        .filter(|(k, _)| matches!(k.as_ref(), "v" | "id" | "list"))
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    url.set_query(None);
    url.set_fragment(None);
    if !ids.is_empty() {
        url.query_pairs_mut().extend_pairs(ids);
    }
    Some(url.into())
}

fn clean(v: &Value) -> Option<Value> {
    match v {
        Value::Null => None,
        Value::Array(items) => {
            let a: Vec<_> = items.iter().filter_map(clean).collect();
            (!a.is_empty()).then_some(Value::Array(a))
        }
        Value::Object(obj) => {
            let map: serde_json::Map<_, _> = obj
                .iter()
                .filter_map(|(key, value)| {
                    let k = key.to_ascii_lowercase();
                    if k.starts_with('_')
                        || matches!(
                            k.as_str(),
                            "url"
                                | "urls"
                                | "original_url"
                                | "thumbnail"
                                | "fragments"
                                | "filepath"
                                | "filename"
                                | "requested_downloads"
                                | "data"
                                | "entries"
                                | "player_url"
                                | "manifest_url"
                                | "fragment_base_url"
                                | "manifest_stream_number"
                                | "base_url"
                                | "download_url"
                                | "stream_url"
                                | "hls_key"
                                | "http_post_data"
                                | "hls_aes"
                                | "downloader_options"
                                | "source_address"
                                | "proxy"
                                | "request_data"
                        )
                        || [
                            "cookie",
                            "header",
                            "password",
                            "secret",
                            "token",
                            "signature",
                            "authorization",
                            "credential",
                            "post_data",
                            "query",
                            "session",
                            "api_key",
                            "auth_data",
                            "bearer",
                            "access_key",
                        ]
                        .iter()
                        .any(|s| k.contains(s))
                    {
                        return None;
                    }
                    let field = if k.ends_with("_url") {
                        Value::String(public_page(value.as_str()?)?)
                    } else {
                        clean(value)?
                    };
                    Some((key.clone(), field))
                })
                .collect();
            (!map.is_empty()).then_some(Value::Object(map))
        }
        Value::String(s) if s.is_empty() => None,
        Value::String(s)
            if !s.contains(char::is_whitespace)
                && (s.starts_with("https://") || s.starts_with("http://")) =>
        {
            public_page(s).map(Value::String)
        }
        _ => Some(v.clone()),
    }
}

pub(super) fn document(data: &Value) -> Value {
    clean(data).unwrap_or_else(|| serde_json::json!({}))
}

pub(super) fn path(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("metadata-{id}.json"))
}

pub(super) fn save(dir: &Path, id: u64, metadata: &Value) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut tmp, metadata)?;
    tmp.persist(path(dir, id))?;
    Ok(())
}

fn text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => {
            let list = a
                .iter()
                .filter_map(|v| v.as_str().or_else(|| v["name"].as_str()))
                .collect::<Vec<_>>()
                .join(", ");
            (!list.is_empty()).then_some(list)
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

pub(super) fn write(movie: &Path, doc: &Value) -> Result<()> {
    let mut changes = Changes::default();
    for key in ["MAJOR_BRAND", "MINOR_VERSION", "COMPATIBLE_BRANDS"] {
        changes.tags.push(Change::Remove {
            system: System::Matroska,
            scope: Scope::File,
            key: key.into(),
        });
    }
    let mut set = |key: &str, value: String| {
        changes.tags.push(Change::Set {
            system: System::Matroska,
            scope: Scope::File,
            key: key.into(),
            value: Tag::Text(value),
        });
    };
    for (key, fields) in [
        ("TITLE", &["title"][..]),
        ("DESCRIPTION", &["description"]),
        ("ARTIST", &["artist", "creator", "uploader"]),
        ("COMMENT", &["webpage_url"]),
        ("PURL", &["webpage_url"]),
        ("SOURCE_URL", &["webpage_url"]),
        ("YT_DLP_EXTRACTOR", &["extractor"]),
        ("YT_DLP_ID", &["id"]),
        ("YT_DLP_SLUG", &["display_id"]),
        ("KEYWORDS", &["tags"]),
        ("ACTORS", &["cast", "uploader"]),
        ("ALBUM_ARTIST", &["channel", "uploader"]),
        ("ALBUM", &["album", "channel", "uploader"]),
        ("GENRE", &["genre", "categories"]),
        ("COPYRIGHT", &["license"]),
        ("CHANNEL", &["channel"]),
        ("UPLOADER", &["uploader"]),
        ("LANGUAGE", &["language"]),
    ] {
        if let Some(value) = fields.iter().find_map(|k| text(&doc[*k])) {
            set(key, value);
        }
    }
    if let Some(date) = doc["upload_date"]
        .as_str()
        .filter(|s| s.len() == 8 && s.bytes().all(|b| b.is_ascii_digit()))
    {
        set(
            "DATE",
            format!("{}-{}-{}", &date[..4], &date[4..6], &date[6..]),
        );
    }
    // Preserve nested records, numeric types and site-specific fields without
    // inventing a lossy mapping for every extractor.
    let json = serde_json::to_string(doc)?;
    set("YT_DLP_METADATA", json.clone());
    if let Some(list) = doc["chapters"].as_array() {
        let ns = |v: &Value| {
            v.as_f64()
                .filter(|s| *s >= 0.)
                .map(|s| (s * 1e9).round() as u64)
        };
        let marks: Vec<_> = list
            .iter()
            .filter_map(|c| {
                Some(Mark {
                    start_ns: ns(&c["start_time"])?,
                    end_ns: ns(&c["end_time"]),
                    title: c["title"].as_str().unwrap_or_default().into(),
                })
            })
            .collect();
        if !marks.is_empty() {
            changes.chapters = Some(Chapters::from_marks(&marks));
        }
    }
    let title = text(&doc["title"]).map(Some);
    changes
        .plan_matroska(
            movie,
            Matroska {
                title,
                ..Default::default()
            },
        )?
        .apply()?;
    // Adding tracks or a large metadata document can consume the spare front
    // space. Restore it with a packet-verified copy before publication.
    if frontload::check(movie)?.findings.iter().any(|f| {
        matches!(
            f,
            frontload::Finding::LittleRoom { .. } | frontload::Finding::NoFrontVoid
        )
    }) {
        let copy = movie.with_file_name("reserved.mkv");
        frontload::mkv::copy::copy(movie, &copy, Default::default())?;
        fs::rename(copy, movie)?;
    }
    ensure!(
        frontload::tags::read(movie)?
            .tags
            .iter()
            .any(|t| t.scope == Scope::File
                && t.key == "YT_DLP_METADATA"
                && t.value.text() == Some(&json)),
        "metadata verification failed"
    );
    Ok(())
}

#[test]
fn transport_is_private() {
    let v = document(
        &serde_json::json!({"title":"Test","view_count":0,"webpage_url":"https://example.org/watch?v=x&sig=private","http_headers":{"Referer":"private"},"formats":[{"url":"private","cookies":"private","width":640,"fragments":[{"path":"private"}]}],"chapters":[{"title":"One"}],"subtitles":{"en":[{"url":"private","ext":"vtt"}]}}),
    );
    assert!(!v.to_string().contains("private"));
    assert_eq!(v["webpage_url"], "https://example.org/watch?v=x");
    assert_eq!(v["formats"][0]["width"], 640);
    assert_eq!(v["view_count"], 0);
}
