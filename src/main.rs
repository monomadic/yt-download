//! Loopback experiment for a pre-indexed MKV with front padding.
use anyhow::{Context, Result, bail, ensure};
use frontload_containers::matroska::{
    ebml::{read_id, read_size},
    element_ids::{CLUSTER, EBML, SEGMENT, VOID},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
    time::Duration,
};

const CHUNK: u64 = 256 * 1024;
const SLOT: usize = 16384;
const WORKERS: u64 = 6;

#[derive(Serialize, Deserialize, Debug)]
struct Record {
    version: u32,
    url: String,
    total: u64,
    committed: u64,
    overlap: String,
    hashes: Vec<String>,
}

// Only touch a real top-level Void. Never scan payload bytes for a marker.
fn slots(data: &[u8]) -> Result<usize> {
    let mut pos = 0;
    let mut segment = false;
    while pos < data.len() {
        let (id, n) = read_id(&data[pos..]).context("invalid EBML ID")?;
        pos += n;
        let (size, n) = read_size(&data[pos..]).context("invalid size")?;
        pos += n;
        let len = size.known().context("expected finite MKV")? as usize;
        match id {
            EBML if !segment => {}
            SEGMENT if !segment => {
                segment = true;
                continue;
            }
            VOID if segment && len >= 2 * SLOT && pos + 2 * SLOT <= data.len() => return Ok(pos),
            CLUSTER => break,
            _ => ensure!(segment, "invalid MKV header"),
        }
        pos = pos.checked_add(len).context("overflow")?;
    }
    bail!("need 32 KiB of front Void within the first 256 KiB")
}

fn digest(data: &[u8]) -> String {
    blake3::hash(data).to_hex().to_string()
}

fn publish(file: &mut File, base: usize, r: &Record) -> Result<()> {
    let json = serde_json::to_vec(r)?;
    ensure!(json.len() <= SLOT - 32, "checkpoint full");
    let mut buf = [0; SLOT];
    buf[32..32 + json.len()].copy_from_slice(&json);
    let hash = blake3::hash(&buf[32..]);
    buf[..32].copy_from_slice(hash.as_bytes());
    file.sync_data()?;
    file.seek(SeekFrom::Start((base + SLOT * (r.hashes.len() % 2)) as u64))?;
    file.write_all(&buf)?;
    file.sync_data()?;
    Ok(())
}

fn recover(file: &mut File) -> Result<(usize, Record)> {
    let mut head = vec![0; CHUNK as usize];
    file.read_exact(&mut head)?;
    let base = slots(&head)?;
    let r = head[base..base + 2 * SLOT]
        .as_chunks::<SLOT>()
        .0
        .iter()
        .filter_map(|slot| {
            let (hash, json) = slot.split_at(32);
            if blake3::hash(json).as_bytes() != hash {
                return None;
            }
            let end = json.iter().position(|&b| b == 0).unwrap_or(json.len());
            serde_json::from_slice::<Record>(&json[..end]).ok()
        })
        .max_by_key(|r| r.committed)
        .context("no valid recovery record")?;
    ensure!(
        r.version == 1
            && r.total >= r.committed
            && r.committed >= CHUNK
            && r.committed <= file.metadata()?.len()
            && r.hashes.len() as u64 == r.committed.div_ceil(CHUNK)
            && (r.committed == r.total || r.committed.is_multiple_of(CHUNK)),
        "invalid checkpoint"
    );
    // The source fixture has zero padding. Hash the original bytes.
    head[base..base + 2 * SLOT].fill(0);
    for (i, expected) in r.hashes.iter().enumerate() {
        let len = (r.committed - i as u64 * CHUNK).min(CHUNK) as usize;
        if i > 0 {
            file.read_exact(&mut head[..len])?
        }
        ensure!(digest(&head[..len]) == *expected, "damaged chunk {i}");
    }
    Ok((base, r))
}

fn fixture_url(url: &str) -> Result<()> {
    let port = url
        .strip_prefix("http://127.0.0.1:")
        .and_then(|s| s.strip_suffix("/media.mkv"))
        .context("loopback fixture only")?;
    port.parse::<u16>()?;
    Ok(())
}

fn resolve(url: &str) -> Result<String> {
    fixture_url(url)?;
    let result = std::process::Command::new("yt-dlp")
        .args([
            "--ignore-config",
            "--no-cache-dir",
            "--simulate",
            "--dump-single-json",
            "--no-playlist",
            "--proxy",
            "",
            "--",
            url,
        ])
        .output()?;
    ensure!(
        result.status.success(),
        "yt-dlp failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let info: serde_json::Value = serde_json::from_slice(&result.stdout)?;
    Ok(info["url"]
        .as_str()
        .context("expected direct media")?
        .to_owned())
}

fn fetch(agent: &ureq::Agent, url: &str, start: u64, end: u64) -> Result<(Vec<u8>, u64)> {
    fixture_url(url)?;
    let res = agent
        .get(url)
        .set("Range", &format!("bytes={start}-{}", end - 1))
        .set("Accept-Encoding", "identity")
        .call()?;
    ensure!(res.status() == 206, "server ignored range");
    let total = res
        .header("Content-Range")
        .and_then(|s| s.strip_prefix(&format!("bytes {start}-{}/", end - 1)))
        .context("range mismatch")?
        .parse()?;
    ensure!(total >= end, "invalid size");
    let mut data = Vec::new();
    res.into_reader()
        .take(end - start + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() as u64 == end - start, "bad body length");
    Ok((data, total))
}

fn append(file: &mut File, base: usize, r: &mut Record, data: &[u8]) -> Result<()> {
    file.seek(SeekFrom::Start(r.committed))?;
    file.write_all(data)?;
    r.hashes.push(digest(data));
    r.committed += data.len() as u64;
    file.seek(SeekFrom::Start(r.committed - 4096))?;
    let mut tail = [0; 4096];
    file.read_exact(&mut tail)?;
    r.overlap = digest(&tail);
    publish(file, base, r)?;
    println!("committed {} / {}", r.committed, r.total);
    Ok(())
}

fn transfer(
    agent: &ureq::Agent,
    file: &mut File,
    base: usize,
    r: &mut Record,
    stop: u64,
) -> Result<()> {
    let url = r.url.clone();
    let total = r.total;
    std::thread::scope(|scope| -> Result<()> {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut next = r.committed;
        let mut pending = BTreeMap::new();
        let mut active = 0;
        while r.committed < stop {
            while active < WORKERS && next < stop && next < r.committed + 2 * WORKERS * CHUNK {
                let start = next;
                next = (next + CHUNK).min(total);
                let end = next;
                let tx = tx.clone();
                let url = &url;
                scope.spawn(move || {
                    let _ = tx.send((start, fetch(agent, url, start, end)));
                });
                active += 1;
            }
            let (start, result) = rx.recv()?;
            active -= 1;
            let (data, size) = result?;
            ensure!(size == total, "size changed");
            pending.insert(start, data);
            while let Some(data) = pending.remove(&r.committed) {
                append(file, base, r, &data)?
            }
        }
        Ok(())
    })
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(10))
        .build();
    let (mut file, base, mut r, percent) = match args.as_slice() {
        [cmd, url, path, p] if cmd == "start" => {
            let percent = p.parse::<u64>()?;
            ensure!((1..=100).contains(&percent), "invalid percentage");
            let url = resolve(url)?;
            let (head, total) = fetch(&agent, &url, 0, CHUNK)?;
            let base = slots(&head)?;
            ensure!(
                base + 2 * SLOT <= head.len() - 4096
                    && head[base..base + 2 * SLOT].iter().all(|&b| b == 0),
                "need zero padding"
            );
            ensure!(total <= 200 * CHUNK, "fixture limit 50 MiB");
            let mut file = File::options()
                .read(true)
                .write(true)
                .create_new(true)
                .open(path)?;
            let mut r = Record {
                version: 1,
                url,
                total,
                committed: 0,
                overlap: String::new(),
                hashes: vec![],
            };
            append(&mut file, base, &mut r, &head)?;
            (file, base, r, percent)
        }
        [cmd, path] if cmd == "resume" => {
            let mut file = File::options().read(true).write(true).open(path)?;
            let (base, r) = recover(&mut file)?;
            let (tail, total) = fetch(&agent, &r.url, r.committed - 4096, r.committed)?;
            ensure!(
                total == r.total && digest(&tail) == r.overlap,
                "source mismatch"
            );
            file.set_len(r.committed)?;
            (file, base, r, 100)
        }
        [cmd, path, out] if cmd == "finish" => {
            let (_, r) = recover(&mut File::open(path)?)?;
            ensure!(
                r.committed == r.total && std::fs::metadata(path)?.len() == r.total,
                "incomplete"
            );
            let out = Path::new(out);
            ensure!(!out.try_exists()?, "output exists");
            frontload::mkv::copy::copy(Path::new(path), out, Default::default())?;
            let report = frontload::check(out)?;
            ensure!(report.ok(), "{report:?}");
            return Ok(());
        }
        _ => bail!("start URL FILE PERCENT | resume FILE | finish FILE OUTPUT"),
    };
    let stop = r.total * percent / 100;
    transfer(&agent, &mut file, base, &mut r, stop)
}
