//! HLS transport streams use Annex B video and ADTS AAC. Matroska needs
//! length-prefixed NALs and raw audio with codec configuration on the track.
use super::*;
use frontload_containers::{
    bitstream::annexb_nals,
    isobmff::{AvcConfig, HevcConfig},
    mpegts::Codec,
};

fn dimensions(sets: &[&[u8]]) -> Result<(u32, u32)> {
    unsafe extern "C" {
        fn yt_dimensions(
            count: usize,
            sets: *const *const u8,
            sizes: *const usize,
            w: *mut i32,
            h: *mut i32,
        ) -> bool;
    }
    let pointers: Vec<_> = sets.iter().map(|s| s.as_ptr()).collect();
    let sizes: Vec<_> = sets.iter().map(|s| s.len()).collect();
    let (mut width, mut height) = (0, 0);
    // SAFETY: both parallel arrays and every borrowed NAL live through the synchronous call.
    ensure!(
        unsafe {
            yt_dimensions(
                sets.len(),
                pointers.as_ptr(),
                sizes.as_ptr(),
                &mut width,
                &mut height,
            )
        },
        "invalid video dimensions"
    );
    Ok((width as u32, height as u32))
}

fn track(codec: &Codec, first: &[u8]) -> Result<TrackSpec> {
    match codec {
        Codec::H264 | Codec::Hevc => {
            let hevc = *codec == Codec::Hevc;
            let nals = annexb_nals(first);
            let find = |kind| {
                nals.iter()
                    .copied()
                    .find(|n| {
                        n.first()
                            .is_some_and(|b| (if hevc { (b >> 1) & 63 } else { b & 31 }) == kind)
                    })
                    .context("missing video parameter set")
            };
            let mut spec = TrackSpec::new(
                TrackKind::Video,
                if hevc {
                    "V_MPEGH/ISO/HEVC"
                } else {
                    "V_MPEG4/ISO/AVC"
                },
            );
            if hevc {
                let (v, s, p) = (find(32)?, find(33)?, find(34)?);
                spec.codec_private = HevcConfig::from_parameter_sets(v, s, p, 4)?.to_bytes();
                spec.video_size = Some(dimensions(&[v, s, p])?);
            } else {
                let (s, p) = (find(7)?, find(8)?);
                spec.codec_private = AvcConfig::from_parameter_sets(s, p, 4)?.to_bytes();
                spec.video_size = Some(dimensions(&[s, p])?);
            }
            Ok(spec)
        }
        Codec::AacAdts | Codec::Ac3 | Codec::Eac3 | Codec::MpegAudio => {
            let audio = mpegts::frame_info(codec, first).context("invalid audio frame")?;
            let mut spec = TrackSpec::new(
                TrackKind::Audio,
                match codec {
                    Codec::AacAdts => "A_AAC".to_string(),
                    Codec::Ac3 => "A_AC3".into(),
                    Codec::Eac3 => "A_EAC3".into(),
                    _ => format!("A_MPEG/L{}", audio.variant),
                },
            );
            spec.audio = Some((audio.sample_rate.into(), audio.channels.into(), None));
            spec.default_duration_ns =
                Some(u64::from(audio.samples) * 1_000_000_000 / u64::from(audio.sample_rate));
            if *codec == Codec::AacAdts {
                let rate = (first[2] >> 2) & 15;
                let channels = ((first[2] & 1) << 2) | (first[3] >> 6);
                ensure!(channels != 0, "unsupported AAC channel layout");
                spec.codec_private = vec![
                    (audio.variant << 3) | (rate >> 1),
                    (rate << 7) | (channels << 3),
                ];
            }
            Ok(spec)
        }
        _ => bail!("unsupported MPEG-TS codec {}", codec.name()),
    }
}

fn payload(codec: &Codec, mut bytes: Vec<u8>) -> Result<Vec<u8>> {
    match codec {
        Codec::H264 | Codec::Hevc => {
            let mut out = Vec::with_capacity(bytes.len());
            for n in annexb_nals(&bytes) {
                out.extend_from_slice(&u32::try_from(n.len())?.to_be_bytes());
                out.extend_from_slice(n);
            }
            Ok(out)
        }
        Codec::AacAdts => {
            ensure!(
                bytes.len() >= 9 && mpegts::frame_bytes(codec, &bytes) == Some(bytes.len()),
                "bad ADTS frame"
            );
            bytes.drain(..if bytes[1] & 1 == 1 { 7 } else { 9 });
            Ok(bytes)
        }
        _ => Ok(bytes),
    }
}

pub(super) fn remux(path: &Path, movie: &Path, plan: mkv::Plan, w: &Worker) -> Result<()> {
    let src = ReadSeekSource::new(BufReader::new(File::open(path)?))?;
    let input = mpegts::open(&src)?;
    let mut tracks = vec![];
    let mut cursors = vec![];
    for (i, s) in input.streams.iter().enumerate() {
        if !matches!(s.kind(), mpegts::Kind::Audio | mpegts::Kind::Video) {
            continue;
        }
        let mut spec = track(&s.codec, &input.read_unit(&src, i, 0)?)?;
        spec.language = s.language.clone();
        let first = s
            .units
            .first()
            .and_then(|u| u.pts)
            .context("missing initial timestamp")?;
        cursors.push((i, 0, first, spec.default_duration_ns));
        tracks.push(spec);
    }
    let origin = cursors
        .iter()
        .map(|c| c.2)
        .min()
        .context("empty transport stream")?;
    let mut mux = mkv::Writer::new(
        BufWriter::new(File::create_new(movie)?),
        tracks,
        Default::default(),
        plan,
    )?;
    while let Some((track, (stream, index, pts, duration))) = cursors
        .iter_mut()
        .enumerate()
        .filter(|(_, c)| c.1 < input.streams[c.0].units.len())
        .min_by_key(|(_, c)| c.2)
    {
        if *index % 2048 == 0 {
            w.running()?
        }
        let s = &input.streams[*stream];
        let data = payload(&s.codec, input.read_unit(&src, *stream, *index)?)?;
        let ns = i64::try_from(i128::from(*pts - origin) * 1_000_000_000 / 90_000)?;
        mux.write_frame(track, ns, s.units[*index].key, &data, None)?;
        *index += 1;
        if let Some(next) = s.units.get(*index) {
            *pts = next
                .pts
                .or_else(|| {
                    duration.map(|ns| *pts + ((ns * 90000 + 500_000_000) / 1_000_000_000) as i64)
                })
                .context("video timestamp missing")?;
        }
    }
    mux.finish()?.flush()?;
    Ok(())
}
