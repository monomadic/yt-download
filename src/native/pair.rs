//! Two independent HTTP-backed Matroska inputs, one portable output.
use super::{fetch, resolve};
use anyhow::{Context, Result, ensure};
use frontload::{
    media::matroska::ByteSource,
    mkv::{Demuxer, OpenOptions, Packet, TrackKind, progressive::Mux},
};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::VecDeque,
    fs::File,
    io::{self, Write},
    path::Path,
    thread,
};

struct Remote {
    agent: ureq::Agent,
    url: String,
    total: u64,
    page: u64,
    cache: RefCell<VecDeque<(u64, Vec<u8>)>>,
}

impl Remote {
    // Fill a small window at the exact position requested by the demuxer.
    // A tail Cues read must not pull in the intervening media.
    fn read(&self, mut pos: u64, mut dest: &mut [u8]) -> Result<()> {
        ensure!(
            pos <= self.total && dest.len() as u64 <= self.total - pos,
            "range outside source"
        );
        let mut cache = self.cache.borrow_mut();
        while !dest.is_empty() {
            let base = pos / self.page * self.page;
            if !cache.iter().any(|(offset, _)| *offset == base) {
                let (url, agent, total, page) = (&self.url, &self.agent, self.total, self.page);
                thread::scope(|scope| -> Result<()> {
                    let mut jobs = Vec::new();
                    for start in (0..3).map(|i| base + i * page) {
                        if start >= total || cache.iter().any(|(k, _)| *k == start) {
                            continue;
                        }
                        jobs.push((
                            start,
                            scope
                                .spawn(move || fetch(agent, url, start, (start + page).min(total))),
                        ));
                    }
                    for (start, job) in jobs {
                        let (bytes, size) = job
                            .join()
                            .map_err(|_| anyhow::anyhow!("range worker failed"))??;
                        ensure!(size == total, "size changed");
                        cache.push_back((start, bytes));
                        if cache.len() > 12 {
                            cache.pop_front();
                        }
                    }
                    Ok(())
                })?;
            }
            let page = &cache
                .iter()
                .find(|(at, _)| *at == base)
                .context("missing page")?
                .1;
            let bytes = &page[(pos - base) as usize..];
            let n = bytes.len().min(dest.len());
            dest[..n].copy_from_slice(&bytes[..n]);
            dest = &mut dest[n..];
            pos += n as u64;
        }
        Ok(())
    }
}

impl ByteSource for Remote {
    fn len(&self) -> u64 {
        self.total
    }
    fn read_at(&self, pos: u64, dest: &mut [u8]) -> io::Result<()> {
        self.read(pos, dest).map_err(io::Error::other)
    }
}

#[derive(Serialize, Deserialize)]
struct Cursor {
    cluster: u64,
    offset: u64,
    lace: u16,
    pts_ns: i64,
    overlap: String,
}
#[derive(Serialize, Deserialize)]
struct Source {
    url: String,
    total: u64,
    next: Option<Cursor>,
}
#[derive(Serialize, Deserialize)]
struct Record {
    version: u8,
    sources: [Source; 2],
    output: u64,
    prefix: String,
}

struct Input {
    reader: Demuxer<Remote>,
    next: Option<Packet>,
}

impl Input {
    fn open(
        agent: &ureq::Agent,
        url: &str,
        kind: TrackKind,
        saved: Option<&Source>,
    ) -> Result<Self> {
        let (_, total) = fetch(agent, url, 0, 1)?;
        ensure!(
            total < 1 << 56 && saved.is_none_or(|s| s.total == total),
            "source size changed"
        );
        let remote = Remote {
            agent: agent.clone(),
            url: url.into(),
            total,
            page: if kind == TrackKind::Video {
                65536
            } else {
                16384
            },
            cache: RefCell::default(),
        };
        let mut reader = Demuxer::with_options(
            remote,
            OpenOptions {
                index: false,
                ..Default::default()
            },
        )?;
        ensure!(
            reader.tracks().len() == 1 && reader.tracks()[0].kind == kind,
            "expected one {kind:?} track"
        );
        let next = match saved {
            None => Some(reader.next_packet()?.context("empty track")?),
            Some(source) => match &source.next {
                None => None,
                Some(cursor) => {
                    ensure!(
                        overlap(reader.source(), cursor.offset)? == cursor.overlap,
                        "source overlap changed"
                    );
                    reader.restart_cluster(cursor.cluster)?;
                    loop {
                        let p = reader.next_packet()?.context("missing saved packet")?;
                        ensure!(p.offset <= cursor.offset, "passed saved packet");
                        if p.offset == cursor.offset && p.lace == cursor.lace {
                            ensure!(p.pts_ns == cursor.pts_ns, "source timing changed");
                            break Some(p);
                        }
                    }
                }
            },
        };
        Ok(Self { reader, next })
    }

    fn state(&self) -> Result<Source> {
        let remote = self.reader.source();
        let next = if let Some(p) = &self.next {
            Some(Cursor {
                cluster: self.reader.cluster_offset().context("missing cluster")?,
                offset: p.offset,
                lace: p.lace,
                pts_ns: p.pts_ns,
                overlap: overlap(remote, p.offset)?,
            })
        } else {
            None
        };
        Ok(Source {
            url: remote.url.clone(),
            total: remote.total,
            next,
        })
    }
}

fn overlap(remote: &Remote, offset: u64) -> Result<String> {
    let mut buf = vec![0; offset.min(4096) as usize];
    remote.read(offset - buf.len() as u64, &mut buf)?;
    Ok(blake3::hash(&buf).to_hex().to_string())
}

fn inputs(agent: &ureq::Agent, urls: [&str; 2], saved: Option<&Record>) -> Result<[Input; 2]> {
    thread::scope(|scope| {
        let open = |i: usize, kind| -> Result<Input> {
            let url = if saved.is_none() {
                resolve(urls[i])?
            } else {
                urls[i].to_string()
            };
            Input::open(agent, &url, kind, saved.map(|r| &r.sources[i]))
        };
        let video = scope.spawn(move || open(0, TrackKind::Video));
        let audio = open(1, TrackKind::Audio)?;
        Ok([
            video
                .join()
                .map_err(|_| anyhow::anyhow!("video worker failed"))??,
            audio,
        ])
    })
}

struct Output {
    file: File,
    mux: Mux,
    hash: blake3::Hasher,
    generation: u64,
    end: u64,
}

impl Output {
    fn save(&mut self, inputs: &[Input; 2], report: &mut super::Reporter) -> Result<()> {
        let bytes = self.mux.drain()?;
        if bytes.is_empty() {
            return Ok(());
        }
        self.file.write_all(&bytes)?;
        self.hash.update(&bytes);
        self.end += bytes.len() as u64;
        self.generation = self
            .generation
            .checked_add(1)
            .context("generation overflow")?;
        let state = Record {
            version: 3,
            sources: [inputs[0].state()?, inputs[1].state()?],
            output: self.end,
            prefix: self.hash.finalize().to_hex().to_string(),
        };
        self.mux.slots().publish(
            &mut self.file,
            self.generation,
            &serde_json::to_vec(&state)?,
        )?;
        report(super::Commit::Paired(self.end, self.generation))?;
        Ok(())
    }

    fn transfer(
        mut self,
        mut inputs: [Input; 2],
        stop: i64,
        report: &mut super::Reporter,
    ) -> Result<()> {
        let mut start = None;
        let mut buffered = 0usize;
        loop {
            // Compare only the two queue heads. Sorting video packets by PTS
            // would break decode order for streams with B frames.
            let i = match (&inputs[0].next, &inputs[1].next) {
                (Some(v), Some(a)) => usize::from(a.pts_ns < v.pts_ns),
                (Some(_), None) => 0,
                (None, Some(_)) => 1,
                (None, None) => break,
            };
            let packet = inputs[i].next.as_ref().context("missing packet")?;
            let time = packet.pts_ns;
            if time >= stop && start.is_some() {
                break;
            }
            if buffered >= 8 * 1024 * 1024
                || start.is_some_and(|t| time.saturating_sub(t) >= 1_000_000_000)
            {
                self.save(&inputs, report)?;
                buffered = 0;
                start = None;
            }
            start.get_or_insert(time);
            self.mux.push(i, packet)?;
            buffered += packet.data.len();
            inputs[i].next = inputs[i].reader.next_packet()?;
        }
        self.save(&inputs, report)
    }
}

fn mux(inputs: &[Input; 2]) -> Result<Mux> {
    Ok(Mux::new(&[
        &inputs[0].reader.tracks()[0],
        &inputs[1].reader.tracks()[0],
    ])?)
}

pub fn start(
    agent: &ureq::Agent,
    urls: [&str; 2],
    path: &str,
    percent: u64,
    report: &mut super::Reporter,
) -> Result<()> {
    ensure!((1..=100).contains(&percent), "invalid percentage");
    let inputs = inputs(agent, urls, None)?;
    let stop = if percent == 100 {
        i64::MAX
    } else {
        let duration = inputs[0]
            .reader
            .duration_ns()
            .context("percentage needs video duration")?;
        i64::try_from(u128::from(duration) * u128::from(percent) / 100)?
    };
    let mux = mux(&inputs)?;
    let mut file = File::options()
        .create_new(true)
        .read(true)
        .write(true)
        .open(path)?;
    file.try_lock()?;
    file.write_all(mux.header())?;
    let end = mux.header().len() as u64;
    let hash = mux.slots().hash_prefix(&mut file, end)?;
    Output {
        file,
        mux,
        hash,
        end,
        generation: 0,
    }
    .transfer(inputs, stop, report)
}

pub(super) fn handle(
    agent: &ureq::Agent,
    path: &str,
    out: Option<&str>,
    checkpoint: super::Checkpoint,
    report: &mut super::Reporter,
) -> Result<()> {
    let super::Checkpoint {
        mut file,
        slots,
        generation,
        json,
    } = checkpoint;
    let state: Record = serde_json::from_slice(&json)?;
    let hash = slots.hash_prefix(&mut file, state.output)?;
    ensure!(
        hash.finalize().to_hex().as_str() == state.prefix,
        "damaged prefix"
    );
    let complete = state.sources.iter().all(|s| s.next.is_none());
    if let Some(out) = out {
        ensure!(
            complete && state.output == file.metadata()?.len(),
            "incomplete"
        );
        let result =
            frontload::repair::repair(Path::new(path), Path::new(out), Default::default())?;
        ensure!(
            result.blocks_lost == 0 && frontload::check(Path::new(out))?.ok(),
            "invalid final copy"
        );
    } else if !complete {
        let inputs = inputs(
            agent,
            [&state.sources[0].url, &state.sources[1].url],
            Some(&state),
        )?;
        let mux = mux(&inputs)?;
        ensure!(
            mux.slots().range() == slots.range(),
            "track header size changed"
        );
        let first = slots
            .hash_prefix(&mut file, mux.header().len() as u64)?
            .finalize();
        ensure!(
            first == blake3::hash(&mux.header()[..slots.range().start]),
            "track header changed"
        );
        file.set_len(state.output)?;
        use std::io::Seek;
        file.seek(io::SeekFrom::Start(state.output))?;
        Output {
            file,
            mux,
            hash,
            end: state.output,
            generation,
        }
        .transfer(inputs, i64::MAX, report)?;
    }
    Ok(())
}
