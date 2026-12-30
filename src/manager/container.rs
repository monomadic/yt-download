//! Normalize downloaded containers with Frontload, keeping encoded packets intact.
use super::*;
use engine::Worker;
use frontload::{
    convert,
    mkv::{self, Demuxer, TrackKind, TrackSpec},
};
use frontload_containers::{ReadSeekSource, mpegts};
use serde_json::Value;
use std::io::{BufReader, BufWriter, Read};

pub(super) fn verify(path: &Path) -> Result<()> {
    let report = frontload::check(path)?;
    ensure!(
        report.ok(),
        "Frontload output check failed: {:?}",
        report.findings
    );
    let mut reader = Demuxer::from_reader(BufReader::new(File::open(path)?))?;
    let mut needed: Vec<_> = reader
        .tracks()
        .iter()
        .map(|t| matches!(t.kind, TrackKind::Audio | TrackKind::Video))
        .collect();
    ensure!(needed.contains(&true), "output lacks media");
    while needed.contains(&true) {
        let p = reader
            .next_packet()?
            .context("empty audio or video track")?;
        if !p.data.is_empty() {
            needed[p.track] = false;
        }
    }
    Ok(())
}

pub(super) fn assemble(paths: &[PathBuf], movie: &Path, doc: &Value, w: &Worker) -> Result<()> {
    let mut inputs = vec![];
    let mut plan = mkv::Plan::new((doc["duration"].as_f64().unwrap_or(7200.) * 1e9) as u64);
    plan.tag_room += serde_json::to_vec(doc)?.len() as u64;
    for (i, path) in paths.iter().enumerate() {
        w.running()?;
        let mut head = [0; 1024];
        let n = File::open(path)?.read(&mut head)?;
        let dest = if paths.len() == 1 {
            movie.to_owned()
        } else {
            movie.with_file_name(format!("input-{i}.mkv"))
        };
        if head.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
            if paths.len() == 1 {
                mkv::copy::copy(
                    path,
                    &dest,
                    mkv::copy::Options {
                        room: plan.tag_room,
                    },
                )?;
            } else {
                inputs.push(path.clone());
                continue;
            }
        } else if mpegts::sniff(&head[..n]).is_some() {
            transport::remux(path, &dest, plan, w)?;
        } else {
            let report = convert::convert(
                path,
                &dest,
                &convert::Options {
                    target: Some(convert::Target::Mkv),
                    sidecars: false,
                },
            )?;
            for t in report.tracks {
                ensure!(
                    !matches!(t.kind.as_str(), "audio" | "video")
                        || matches!(t.outcome, convert::Outcome::Moved),
                    "Frontload cannot preserve {} track ({})",
                    t.kind,
                    t.codec
                );
            }
        }
        inputs.push(dest);
    }
    if inputs.len() > 1 {
        merge(&inputs, movie, plan, w)?
    }
    Ok(())
}

fn spec(t: &mkv::Track) -> Result<TrackSpec> {
    ensure!(
        t.frames_readable() && t.dolby_vision.is_none(),
        "unsupported track encoding or Dolby Vision mapping"
    );
    let mut spec = TrackSpec::new(t.kind, &t.codec_id);
    spec.codec_private = t.codec_private.clone();
    spec.language = Some(t.language.clone());
    spec.name = (!t.name.is_empty()).then(|| t.name.clone());
    spec.video_size = t.video.as_ref().map(|v| (v.pixel_width, v.pixel_height));
    spec.color = t.video.as_ref().and_then(|v| v.color.clone());
    spec.projection = t.video.as_ref().and_then(|v| v.projection.clone());
    spec.audio = t
        .audio
        .as_ref()
        .map(|a| (a.sampling_frequency, a.channels, a.bit_depth));
    spec.default_duration_ns = t.default_duration_ns;
    spec.codec_delay_ns = t.codec_delay_ns;
    spec.seek_pre_roll_ns = t.seek_pre_roll_ns;
    Ok(spec)
}

// Interleave the heads of the streams. Sorting all packets by PTS would break B frames.
fn merge(inputs: &[PathBuf], movie: &Path, plan: mkv::Plan, w: &Worker) -> Result<()> {
    let mut tracks = vec![];
    let mut streams = vec![];
    for path in inputs {
        let mut reader = Demuxer::from_reader(BufReader::new(File::open(path)?))?;
        let base = tracks.len();
        for t in reader.tracks() {
            tracks.push(spec(t)?)
        }
        let first = reader.next_packet()?.context("empty stream")?;
        streams.push((base, reader, Some(first)));
    }
    let mut mux = mkv::Writer::new(
        BufWriter::new(File::create_new(movie)?),
        tracks,
        Default::default(),
        plan,
    )?;
    let mut count = 0;
    while let Some((base, reader, next)) = streams
        .iter_mut()
        .filter(|s| s.2.is_some())
        .min_by_key(|s| s.2.as_ref().map(|p| p.pts_ns))
    {
        if count % 2048 == 0 {
            w.running()?
        }
        count += 1;
        let p = next.take().context("missing packet")?;
        mux.write_frame_with_discard_padding(
            *base + p.track,
            p.pts_ns,
            p.keyframe,
            &p.data,
            (p.duration_ns > 0).then_some(p.duration_ns),
            p.discard_padding_ns.unwrap_or(0),
        )?;
        *next = reader.next_packet()?;
    }
    mux.finish()?.flush()?;
    Ok(())
}

mod transport;
