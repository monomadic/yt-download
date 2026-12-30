//! Loopback experiment for finite MKVs with complete-cluster checkpoints.
mod pair;
use anyhow::{Context, Result, ensure};
use frontload::mkv::progressive::{self, Slots};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Write},
    path::Path,
    time::Duration,
};

const CHUNK: u64 = 256 * 1024;
const MAX_ELEMENT: usize = 16 * 1024 * 1024;
const WORKERS: u64 = 6;

#[derive(Serialize, Deserialize, Debug)]
struct Record {
    version: u32,
    url: String,
    total: u64,
    committed: u64,
    overlap: String,
    output: u64,
    prefix: String,
}

struct Checkpoint {
    file: File,
    slots: Slots,
    generation: u64,
    json: Vec<u8>,
}

impl Checkpoint {
    fn open(path: &str) -> Result<Self> {
        let mut file = File::options().read(true).write(true).open(path)?;
        file.try_lock()?;
        let (slots, generation, json) = Slots::recover(&mut file)?;
        Ok(Self {
            file,
            slots,
            generation,
            json,
        })
    }
    fn paired(&self) -> Result<bool> {
        #[derive(Deserialize)]
        struct Version {
            version: u8,
        }
        Ok(serde_json::from_slice::<Version>(&self.json)?.version == 3)
    }
}

struct Stream {
    file: File,
    slots: Slots,
    generation: u64,
    record: Record,
    hash: blake3::Hasher,
    buffered: Vec<u8>,
    tail: Vec<u8>,
}

impl Stream {
    fn start(path: &str, url: String, total: u64, head: Vec<u8>) -> Result<Self> {
        let header = progressive::prepare(&head, total)?;
        let mut file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)?;
        file.try_lock()?;
        file.write_all(&header.bytes)?;
        let mut hash = blake3::Hasher::new();
        hash.update(&header.bytes[..header.slots.range().start]);
        let mut stream = Self {
            file,
            slots: header.slots,
            generation: 0,
            hash,
            record: Record {
                version: 2,
                url,
                total,
                committed: header.consumed as u64,
                output: header.bytes.len() as u64,
                overlap: String::new(),
                prefix: String::new(),
            },
            tail: head[..header.consumed].to_vec(),
            buffered: vec![],
        };
        stream.push(&head[header.consumed..])?;
        if stream.generation == 0 {
            stream.checkpoint()?
        }
        Ok(stream)
    }

    fn recover(checkpoint: Checkpoint) -> Result<Self> {
        let Checkpoint {
            mut file,
            slots,
            generation,
            json,
        } = checkpoint;
        let record: Record = serde_json::from_slice(&json)?;
        ensure!(
            record.version == 2
                && record.committed > 0
                && slots.matches(record.committed, record.output, record.total)
                && generation < u64::MAX,
            "invalid checkpoint"
        );
        let hash = slots.hash_prefix(&mut file, record.output)?;
        ensure!(
            hash.finalize().to_hex().as_str() == record.prefix,
            "damaged prefix"
        );
        Ok(Self {
            file,
            slots,
            generation,
            record,
            hash,
            buffered: vec![],
            tail: vec![],
        })
    }

    fn checkpoint(&mut self) -> Result<()> {
        self.tail.drain(..self.tail.len().saturating_sub(4096));
        self.record.overlap = blake3::hash(&self.tail).to_hex().to_string();
        self.record.prefix = self.hash.finalize().to_hex().to_string();
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("generation overflow"))?;
        self.slots.publish(
            &mut self.file,
            self.generation,
            &serde_json::to_vec(&self.record)?,
        )?;
        Ok(())
    }

    fn push(&mut self, data: &[u8]) -> Result<()> {
        self.buffered.extend_from_slice(data);
        let eof = self.record.committed + self.buffered.len() as u64 == self.record.total;
        let ready = progressive::batch(&self.buffered, eof)?;
        if !ready.is_empty() {
            self.file.write_all(&ready)?;
            self.hash.update(&ready);
            self.tail.extend(self.buffered.drain(..ready.len()));
            self.record.committed += ready.len() as u64;
            self.record.output += ready.len() as u64;
            self.checkpoint()?;
        }
        ensure!(
            self.buffered.len() <= MAX_ELEMENT,
            "element exceeds buffer limit"
        );
        Ok(())
    }
}

pub(crate) fn fixture_url(url: &str) -> Result<()> {
    let port = url
        .strip_prefix("http://127.0.0.1:")
        .and_then(|s| s.split_once('/'))
        .filter(|(_, name)| matches!(*name, "media.mkv" | "video.mkv" | "audio.mkv"))
        .map(|(port, _)| port)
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

fn transfer(
    agent: &ureq::Agent,
    stream: &mut Stream,
    stop: u64,
    report: &mut Reporter,
) -> Result<()> {
    let url = stream.record.url.clone();
    let total = stream.record.total;
    let mut cursor = stream.record.committed + stream.buffered.len() as u64;
    std::thread::scope(|scope| -> Result<()> {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut next = cursor;
        let mut pending = BTreeMap::new();
        let mut active = 0;
        while cursor < stop {
            while active < WORKERS && next < stop && next < cursor + 2 * WORKERS * CHUNK {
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
            while let Some(data) = pending.remove(&cursor) {
                let prior = stream.generation;
                stream.push(&data)?;
                if prior != stream.generation {
                    report(Commit::Single(stream.record.committed, total))?;
                }
                cursor += data.len() as u64;
            }
        }
        Ok(())
    })
}

/// Low-level operations for the portable MKV experiments.
pub enum Operation<'a> {
    Start(&'a str, &'a str, u64),
    Pair(&'a str, &'a str, &'a str, u64),
    Resume(&'a str),
    Finish(&'a str, &'a str),
}
/// Single input source bytes and total, or paired output bytes and generation.
pub enum Commit {
    Single(u64, u64),
    Paired(u64, u64),
}
type Reporter<'a> = dyn FnMut(Commit) -> Result<()> + 'a;

/// Run synchronously. Returning an error from the observer stops at a checkpoint.
pub fn execute(op: Operation<'_>, report: &mut Reporter<'_>) -> Result<()> {
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(10))
        .build();
    let (mut stream, percent) = match op {
        Operation::Pair(v, a, path, p) => {
            return pair::start(&agent, [v, a], path, p, report);
        }
        Operation::Start(url, path, percent) => {
            ensure!((1..=100).contains(&percent), "invalid percentage");
            let url = resolve(url)?;
            let (head, total) = fetch(&agent, &url, 0, CHUNK)?;
            (Stream::start(path, url, total, head)?, percent)
        }
        Operation::Resume(path) => {
            let checkpoint = Checkpoint::open(path)?;
            if checkpoint.paired()? {
                return pair::handle(&agent, path, None, checkpoint, report);
            }
            let mut stream = Stream::recover(checkpoint)?;
            let r = &stream.record;
            let (tail, total) = fetch(
                &agent,
                &r.url,
                r.committed.saturating_sub(4096),
                r.committed,
            )?;
            ensure!(
                total == r.total && blake3::hash(&tail).to_hex().as_str() == r.overlap,
                "source mismatch"
            );
            stream.tail = tail;
            stream.file.set_len(r.output)?;
            (stream, 100)
        }
        Operation::Finish(path, out) => {
            let checkpoint = Checkpoint::open(path)?;
            if checkpoint.paired()? {
                return pair::handle(&agent, path, Some(out), checkpoint, report);
            }
            let mut stream = Stream::recover(checkpoint)?;
            let r = &stream.record;
            ensure!(
                r.committed == r.total && std::fs::metadata(path)?.len() == r.output,
                "incomplete"
            );
            let out = Path::new(out);
            ensure!(!out.try_exists()?, "output exists");
            stream.slots.seal(&mut stream.file)?;
            frontload::mkv::copy::copy(Path::new(path), out, Default::default())?;
            let report = frontload::check(out)?;
            ensure!(report.ok(), "{report:?}");
            return Ok(());
        }
    };
    let stop = (u128::from(stream.record.total) * u128::from(percent) / 100) as u64;
    report(Commit::Single(stream.record.committed, stream.record.total))?;
    transfer(&agent, &mut stream, stop, report)
}
