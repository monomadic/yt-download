//! HTTP transport. The extraction result and jar live for one attempt only.
use super::*;
use engine::Worker;
use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use url::Url;

pub(super) struct Client {
    agent: ureq::Agent,
    jar: String,
}

impl Client {
    pub fn new(jar: &tempfile::NamedTempFile) -> Result<Self> {
        Ok(Self {
            agent: ureq::AgentBuilder::new()
                .redirects(0)
                .timeout_connect(Duration::from_secs(15))
                .timeout_read(Duration::from_secs(25))
                .build(),
            jar: fs::read_to_string(jar.path())?,
        })
    }

    fn cookies(&self, url: &Url) -> String {
        let host = url.host_str().unwrap_or_default();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        self.jar
            .lines()
            .filter_map(|line| {
                let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
                if line.starts_with('#') {
                    return None;
                }
                let fields = line.splitn(7, '\t').collect::<Vec<_>>();
                let [domain, sub, path, secure, expiry, key, value] = fields.as_slice() else {
                    return None;
                };
                let domain = domain.trim_start_matches('.');
                if host != domain && !(*sub == "TRUE" && host.ends_with(&format!(".{domain}"))) {
                    return None;
                }
                let rest = url.path().strip_prefix(*path)?;
                if !rest.is_empty() && !path.ends_with('/') && !rest.starts_with('/') {
                    return None;
                }
                if *secure == "TRUE" && url.scheme() != "https" {
                    return None;
                }
                if !expiry.is_empty() && *expiry != "0" && expiry.parse::<u64>().ok()? <= now {
                    return None;
                }
                Some(format!("{key}={value}"))
            })
            .collect::<Vec<_>>()
            .join("; ")
    }

    fn get(
        &self,
        start: &Url,
        format: &Value,
        range: Option<(u64, Option<u64>)>,
    ) -> Result<ureq::Response> {
        let mut url = start.clone();
        for _ in 0..8 {
            validate_url(url.as_str()).context("invalid media URL")?;
            ensure!(
                start.scheme() != "https" || url.scheme() == "https",
                "refusing insecure redirect"
            );
            let mut request = self
                .agent
                .get(url.as_str())
                .set("Accept-Encoding", "identity");
            if let Some(map) = format["http_headers"].as_object() {
                for (k, v) in map {
                    if matches!(
                        k.to_ascii_lowercase().as_str(),
                        "user-agent" | "accept" | "accept-language" | "origin" | "referer"
                    ) && let Some(value) = v.as_str()
                    {
                        request = request.set(k, value);
                    }
                }
            }
            let cookies = self.cookies(&url);
            if !cookies.is_empty() {
                request = request.set("Cookie", &cookies);
            }
            if let Some((from, end)) = range {
                request = request.set(
                    "Range",
                    &format!(
                        "bytes={from}-{}",
                        end.map(|n| n.to_string()).unwrap_or_default()
                    ),
                );
            }
            let response = request.call().map_err(|e| match e {
                ureq::Error::Status(n, _) => anyhow::anyhow!("Media server returned HTTP {n}"),
                ureq::Error::Transport(t) => {
                    anyhow::anyhow!("Network request failed ({:?})", t.kind())
                }
            })?;
            match response.status() {
                200 | 206 => {
                    ensure!(
                        response
                            .header("Content-Encoding")
                            .is_none_or(|v| v.eq_ignore_ascii_case("identity")),
                        "unexpected media encoding"
                    );
                    if response.status() == 206 {
                        let (from, end) = range.context("unexpected partial response")?;
                        let (a, b, _) = content_range(&response)?;
                        ensure!(a == from && end.is_none_or(|n| n == b), "wrong byte range");
                    }
                    return Ok(response);
                }
                301 | 302 | 303 | 307 | 308 => {
                    url = url.join(response.header("Location").context("missing redirect")?)?
                }
                _ => bail!("unexpected media response"),
            }
        }
        bail!("too many redirects")
    }

    fn small(&self, url: &Url, format: &Value) -> Result<(Url, Vec<u8>)> {
        let r = self.get(url, format, None)?;
        let base = Url::parse(r.get_url())?;
        let mut data = vec![];
        const LIMIT: u64 = 16 * 1024 * 1024;
        r.into_reader()
            .take(LIMIT + 1)
            .read_to_end(&mut data)
            .context("reading media resource")?;
        ensure!(data.len() as u64 <= LIMIT, "media resource too large");
        Ok((base, data))
    }

    pub fn artwork(&self, data: &Value, dir: &Path) -> Result<()> {
        if let Some(url) = data["thumbnail"].as_str() {
            let (_, bytes) = self.small(&Url::parse(url)?, data)?;
            File::create_new(dir.join("cover"))?.write_all(&bytes)?;
        }
        Ok(())
    }
}

fn content_range(r: &ureq::Response) -> Result<(u64, u64, u64)> {
    let (range, total) = r
        .header("Content-Range")
        .and_then(|s| s.strip_prefix("bytes "))
        .and_then(|s| s.split_once('/'))
        .context("missing content range")?;
    let (a, b) = range.split_once('-').context("invalid range")?;
    let (a, b, total) = (a.parse::<u64>()?, b.parse::<u64>()?, total.parse::<u64>()?);
    ensure!(a <= b && b < total, "invalid range bounds");
    Ok((a, b, total))
}

struct Meter<'a> {
    w: &'a Worker<'a>,
    start: Instant,
    last: Option<Instant>,
    initial: u64,
}
impl<'a> Meter<'a> {
    fn new(w: &'a Worker<'a>, initial: u64) -> Self {
        Self {
            w,
            start: Instant::now(),
            last: None,
            initial,
        }
    }
    fn update(&mut self, bytes: u64, total: Option<u64>, force: bool) -> Result<()> {
        if !force
            && self
                .last
                .is_some_and(|t| t.elapsed() < Duration::from_millis(250))
        {
            return Ok(());
        }
        self.last = Some(Instant::now());
        let rate = bytes.saturating_sub(self.initial) as f64
            / self.start.elapsed().as_secs_f64().max(0.001);
        let eta = total
            .filter(|_| rate > 0.)
            .map(|t| (t.saturating_sub(bytes) as f64 / rate).ceil() as u64);
        let field = |v: Option<u64>| v.map_or_else(|| "NA".into(), |v| v.to_string());
        self.w.db.job(self.w.job.id, true, |j| {
            ensure!(j.state == Running, "stopped");
            j.progress = Some(format!("{bytes} {} {rate:.0} {}", field(total), field(eta)));
            Ok(())
        })
    }
}

fn stream(url: &Url, f: &Value, client: &Client, path: &Path, w: &Worker) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut out = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let mut offset = out.metadata()?.len();
    let start = offset.saturating_sub(4096);
    let r = client.get(url, f, (offset > 0).then_some((start, None)))?;
    let total = if r.status() == 206 {
        let (_, end, total) = content_range(&r)?;
        ensure!(end + 1 == total && total >= offset, "source size changed");
        Some(total)
    } else {
        offset = 0;
        r.header("Content-Length")
            .map(str::parse::<u64>)
            .transpose()?
    };
    if let (Some(size), Some(total)) = (f["filesize"].as_u64(), total) {
        ensure!(size == total, "source length changed");
    }
    // Retain only a fingerprint of validators. A reused format ID is not
    // proof that the server still has the same representation.
    let validator = blake3::hash(
        serde_json::to_string(&(total, r.header("ETag"), r.header("Last-Modified")))?.as_bytes(),
    );
    let state = path.with_extension("validator");
    if offset > 0 {
        ensure!(
            fs::read(&state).context("missing source validator")? == validator.as_bytes(),
            "source changed since pause"
        );
    } else {
        let mut tmp = tempfile::NamedTempFile::new_in(w.job.work.as_path())?;
        tmp.write_all(validator.as_bytes())?;
        out.set_len(0)?;
        tmp.persist(&state)?;
    }
    let mut input = r.into_reader();
    if offset != 0 {
        let mut old = vec![0; (offset - start) as usize];
        let mut new = old.clone();
        out.seek(SeekFrom::Start(start))?;
        out.read_exact(&mut old)?;
        input
            .read_exact(&mut new)
            .context("missing resume overlap")?;
        ensure!(old == new, "media changed since pause");
    }
    let mut meter = Meter::new(w, offset);
    let mut buf = vec![0; 128 * 1024];
    loop {
        let n = input.read(&mut buf).context("media read failed")?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        offset += n as u64;
        meter.update(offset, total, false)?;
    }
    ensure!(
        offset > 0
            && total
                .or_else(|| f["filesize"].as_u64())
                .is_none_or(|n| n == offset),
        "incomplete media"
    );
    meter.update(offset, total, true)?;
    out.sync_all()?;
    Ok(())
}

struct Segment {
    url: Url,
    range: Option<(u64, u64)>,
}

fn playlist(client: &Client, url: &Url, f: &Value) -> Result<Vec<Segment>> {
    let (base, bytes) = client.small(url, f)?;
    let list = m3u8_rs::parse_media_playlist_res(&bytes)
        .map_err(|_| anyhow::anyhow!("invalid HLS media playlist"))?;
    ensure!(
        list.end_list && !list.segments.is_empty(),
        "expected a finite HLS media playlist"
    );
    let listed = std::str::from_utf8(&bytes)?
        .lines()
        .filter(|s| s.trim().starts_with("#EXTINF:"))
        .count();
    ensure!(list.segments.len() == listed, "incomplete HLS playlist");
    let mut parts = vec![];
    let mut last_map = None;
    let mut push = |uri: &str, range: Option<m3u8_rs::ByteRange>| -> Result<()> {
        let url = base.join(uri)?;
        let range = if let Some(r) = range {
            let from = r
                .offset
                .or_else(|| {
                    parts.last().and_then(|p: &Segment| {
                        (p.url == url).then_some(p.range?.1.checked_add(1)?)
                    })
                })
                .context("missing segment offset")?;
            Some((
                from,
                from.checked_add(r.length.checked_sub(1).context("empty segment")?)
                    .context("invalid segment length")?,
            ))
        } else {
            None
        };
        parts.push(Segment { url, range });
        Ok(())
    };
    for s in list.segments {
        ensure!(
            s.key.is_none_or(|k| k.method == m3u8_rs::KeyMethod::None) && !s.discontinuity,
            "encrypted or discontinuous HLS is unsupported"
        );
        if let Some(map) = s.map
            && last_map.as_ref() != Some(&map)
        {
            ensure!(last_map.is_none(), "HLS initialization changed");
            push(&map.uri, map.byte_range.clone())?;
            last_map = Some(map);
        }
        push(&s.uri, s.byte_range)?;
    }
    Ok(parts)
}

fn segments(client: &Client, f: &Value, url: &Url) -> Result<Vec<Segment>> {
    if f["protocol"]
        .as_str()
        .is_some_and(|s| s.starts_with("m3u8"))
        || url.path().ends_with(".m3u8")
    {
        return playlist(client, url, f);
    }
    if let Some(items) = f["fragments"].as_array() {
        let base = f["fragment_base_url"]
            .as_str()
            .map(Url::parse)
            .transpose()?
            .unwrap_or_else(|| url.clone());
        return items
            .iter()
            .map(|item| {
                let name = item["url"]
                    .as_str()
                    .or_else(|| item["path"].as_str())
                    .context("missing DASH segment")?;
                ensure!(
                    item["range"].is_null() && item["byte_range"].is_null(),
                    "unsupported DASH range"
                );
                Ok(Segment {
                    url: base.join(name)?,
                    range: None,
                })
            })
            .collect();
    }
    Ok(vec![])
}

fn fragment(
    client: &Client,
    f: &Value,
    part: &Segment,
    dir: &Path,
) -> Result<tempfile::NamedTempFile> {
    let mut output = tempfile::NamedTempFile::new_in(dir)?;
    let response = client.get(&part.url, f, part.range.map(|(a, b)| (a, Some(b))))?;
    let expected = if let Some((a, b)) = part.range {
        ensure!(response.status() == 206, "server ignored segment range");
        Some(b - a + 1)
    } else {
        response
            .header("Content-Length")
            .map(str::parse::<u64>)
            .transpose()?
    };
    let size = std::io::copy(&mut response.into_reader(), &mut output)
        .context("segment transfer failed")?;
    ensure!(
        size > 0 && expected.is_none_or(|n| n == size),
        "incomplete segment"
    );
    output.rewind()?;
    Ok(output)
}

fn segmented(client: &Client, f: &Value, parts: &[Segment], path: &Path, w: &Worker) -> Result<()> {
    let dir = path.parent().context("missing work directory")?;
    // Only commit complete groups. Fingerprint the sequence without storing signed URLs.
    use std::os::unix::fs::OpenOptionsExt;
    let mut hash = blake3::Hasher::new();
    for part in parts {
        hash.update(part.url.as_str().as_bytes()).update(&[0]);
        if let Some((a, b)) = part.range {
            hash.update(&a.to_le_bytes()).update(&b.to_le_bytes());
        }
    }
    let fingerprint = hash.finalize().to_hex().to_string();
    let state = path.with_extension("segments");
    let mut out = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let len = out.metadata()?.len();
    let saved: Option<(String, usize, u64)> = fs::read(&state)
        .ok()
        .and_then(|s| serde_json::from_slice(&s).ok());
    let (done, mut bytes) = match saved {
        Some((id, n, b)) if id == fingerprint && n <= parts.len() && b <= len => (n, b),
        _ => (0, 0),
    };
    if done == 0 && state.exists() {
        fs::remove_file(&state)?
    }
    out.set_len(bytes)?;
    out.seek(SeekFrom::Start(bytes))?;
    let mut meter = Meter::new(w, bytes);
    let mut completed = done;
    for group in parts[done..].chunks(4) {
        w.running()?;
        thread::scope(|scope| -> Result<()> {
            let workers: Vec<_> = group
                .iter()
                .map(|part| {
                    scope.spawn(move || {
                        for attempt in 0..=4 {
                            match fragment(client, f, part, dir) {
                                Ok(file) => return Ok(file),
                                Err(e) if attempt == 4 => return Err(e),
                                Err(_) => {
                                    w.running()?;
                                    thread::sleep(Duration::from_millis(250 << attempt));
                                }
                            }
                        }
                        unreachable!()
                    })
                })
                .collect();
            for worker in workers {
                let mut file = worker
                    .join()
                    .map_err(|_| anyhow::anyhow!("segment worker failed"))??;
                bytes += std::io::copy(&mut file, &mut out)?;
                meter.update(bytes, f["filesize_approx"].as_u64(), false)?;
            }
            Ok(())
        })?;
        completed += group.len();
        out.sync_data()?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut tmp, &(&fingerprint, completed, bytes))?;
        tmp.persist(&state)?;
    }
    meter.update(bytes, Some(bytes), true)?;
    Ok(())
}

pub(super) fn download(client: &Client, data: &Value, w: &Worker) -> Result<Vec<PathBuf>> {
    ensure!(data["is_live"] != true, "live streams are unsupported");
    let formats = data["requested_formats"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(std::slice::from_ref(data));
    ensure!(!formats.is_empty(), "no selected media");
    formats
        .iter()
        .enumerate()
        .map(|(index, f)| {
            ensure!(f["has_drm"] != true, "protected media is unsupported");
            let url = Url::parse(f["url"].as_str().context("missing media URL")?)?;
            let parts = segments(client, f, &url)?;
            let key = blake3::hash(
                serde_json::to_string(&(
                    &data["id"],
                    &f["format_id"],
                    &f["ext"],
                    &f["filesize"],
                    parts.is_empty(),
                ))?
                .as_bytes(),
            );
            let path = w
                .job
                .work
                .join(format!("source-{index}-{}.part", &key.to_hex()[..16]));
            log::note(
                &w.db.directory,
                w.job.id,
                &format!("Downloading stream {} of {}", index + 1, formats.len()),
            );
            if parts.is_empty() {
                stream(&url, f, client, &path, w)?;
            } else {
                segmented(client, f, &parts, &path, w)?;
            }
            Ok(path)
        })
        .collect()
}

pub(super) fn subtitles(client: &Client, data: &Value, movie: &Path, w: &Worker) -> Result<()> {
    use frontload::subtitles::{self, Format, TrackOptions};
    let Some(tracks) = data["subtitles"].as_object() else {
        return Ok(());
    };
    for (lang, formats) in tracks {
        if !(lang == "en" || lang.starts_with("en-") || lang.starts_with("en_")) {
            continue;
        }
        let Some((f, format)) = formats
            .as_array()
            .into_iter()
            .flatten()
            .rev()
            .find_map(|f| Some((f, Format::from_extension(f["ext"].as_str()?)?)))
        else {
            continue;
        };
        w.running()?;
        let url = Url::parse(f["url"].as_str().context("missing subtitle URL")?)?;
        let parts = segments(client, f, &url)?;
        let mut subs: Option<subtitles::Subtitles> = None;
        let mut size = 0;
        let urls = if parts.is_empty() {
            vec![Segment { url, range: None }]
        } else {
            parts
        };
        for part in urls {
            ensure!(part.range.is_none(), "unsupported subtitle range");
            let (_, buf) = client.small(&part.url, f)?;
            size += buf.len();
            ensure!(size <= 32 * 1024 * 1024, "subtitle track too large");
            let mut parsed = subtitles::parse(std::str::from_utf8(&buf)?, format.clone())?;
            if let Some(s) = &mut subs {
                s.cues.append(&mut parsed.cues)
            } else {
                subs = Some(parsed)
            }
        }
        if let Some(subs) = subs
            && !subs.cues.is_empty()
        {
            subtitles::add(
                movie,
                &subs.convert(Format::SubRip),
                &TrackOptions {
                    language: Some("eng".into()),
                    name: Some(lang.clone()),
                    ..Default::default()
                },
            )?;
        }
    }
    Ok(())
}
