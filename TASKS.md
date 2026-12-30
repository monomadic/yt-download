# yt-download implementation

See [PROPOSAL.md](PROPOSAL.md) for the product and ownership boundaries. Checked items below apply only to the stated experiment.

## 1. Portable MKV experiment

- [x] Resolve a local HTTP MKV through installed yt-dlp in simulation mode with user config isolated.
- [x] Fetch 256 KiB ranges using six worker slots and a bounded twelve-chunk rolling window. Force a delayed range and check ordered output.
- [x] Create dedicated front recovery space with Frontload. Store two alternating records with URL, size, source and output cursors, 4 KiB overlap digest and a rolling BLAKE3 prefix digest.
- [x] Decode audio and video from partial files at 10%, 25% and 75% targets.
- [x] Move a partial, corrupt its newest checkpoint, append junk and recover from the previous checkpoint. Reject local corruption and altered source overlap.
- [x] Kill a live process after its first checkpoint and resume in another process.
- [x] Finalise to a separate file through Frontload's verified MKV copy, check policy and compare decoded frames with the source.
- [x] Refuse competing writer locks, incomplete finalisation and two damaged recovery slots.
- [ ] Test malformed ranges, short reads, timeouts, disk exhaustion and interrupted initial creation.
- [x] Compare FFprobe packet stream IDs, presentation timestamps, lengths and SHA-256 digests for partial prefixes and final files.
- [ ] Measure startup, memory, throughput and redundant bytes.

### Reproduce

Use the pinned Frontload Git dependency, Cargo, Python 3, yt-dlp and, for tests only, ffprobe and FFmpeg with libx264. The test binds an ephemeral loopback port, generates 24 seconds of test video and silent AAC, and cleans its temporary directory.

```sh
cargo build --locked
python3 tests/portable.py
python3 -B tests/paired.py
cargo clippy --locked -- -D warnings
```

The single-input experiment uses http://127.0.0.1:PORT/media.mkv fixtures. Start with `yt-download start URL FILE PERCENT`, continue with `yt-download resume FILE`, then use `yt-download finish FILE OUTPUT`. The destination must be new. Finish seals the input and makes a separate indexed copy, so allow room for both. Version 2 does not resume version 1 test files.

The source must be a single finite Segment with Info, Tracks and the first Cluster header in the first 256 KiB. No preallocated space is needed. Unknown-length elements, Segment checksums and explicit Cluster Position fields are unsupported. The rolling window fetches whole ranges up to the target. Only complete elements reach disk. The unfinished element buffer has a 16 MiB limit. Resume rehashes the output prefix and refetches the source overlap. The old 50 MiB limit is gone, but large jobs remain untested. Avoid editing partials because tag editors can reuse Void space.

Measured at each target with two 24-second fixtures. Frame counts are video / audio.

| Target | Ordinary MKV bytes | Frames | Pre-padded MKV bytes | Frames |
|---|---:|---:|---:|---:|
| 10% | 742244 | 72 / 136 | 807780 | 72 / 136 |
| 25% | 1731049 | 156 / 300 | 1796585 | 156 / 300 |
| 75% | 5159939 | 432 / 839 | 5384134 | 444 / 863 |

Every partial produced an exact packet prefix. All 1,701 decoded frames matched after finalisation and after kill/resume for both fixtures. This tests FFmpeg opening static prefixes on one Mac. Real sites, independent computers and native playback remain unverified.

### Separate audio and video

Run `yt-download pair VIDEO_URL AUDIO_URL FILE PERCENT` with single-track Matroska inputs on loopback at /video.mkv and /audio.mkv. Use the same resume and finish commands. Percent refers to video duration. Use 100 for unknown duration. The inputs must already share a timeline. The experiment keeps their absolute presentation timestamps at millisecond precision and preserves decode order within each track. It does not estimate offsets or correct clock drift.

Each demuxer reads HTTP ranges on demand, including tail metadata. On a miss it requests up to three adjacent pages in parallel and keeps up to 12 pages (64 KiB per video page, 16 KiB per audio page). The two readers open concurrently. The muxer compares the next packet from each, draining complete clusters at roughly one second or 8 MiB of payload. The version 3 record stores both next-packet cursors (Cluster, byte offset, lace and timestamp), source sizes, overlap digests, output length and prefix hash. Reopening recreates and checks the output header before appending. A resumed input can reread part of a Cluster.

Measured with 24 seconds of H.264 including B-frames and separately encoded AAC with an intentional start offset. Both complete tracks matched their source packet timestamps, sizes, SHA-256 payload hashes and decoded SHA-256 hashes (576 video and 1,117 audio packets).

| Target | Video packets | Audio packets | Last video PTS (ms) | Last audio PTS (ms) |
|---|---:|---:|---:|---:|
| 10% | 57 | 105 | 2333 | 2397 |
| 25% | 144 | 273 | 5958 | 5981 |
| 75% | 432 | 836 | 17958 | 17992 |

At 10% the server supplied 613,900 of 5,856,779 video bytes and 111,571 of 390,098 audio bytes in range responses. The test also opens both tracks with FFmpeg while the writer is active, kills and resumes, rejects size and overlap changes, moves the file and falls back from a torn checkpoint. Continuous playback through EOF as new bytes arrive remains untested.

Finish uses Frontload repair without salvage and a separate indexed copy. Allow disk space for the partial, staging file and output. The CLI still requires two explicit fixture URLs. Website format discovery, MP4 inputs, HLS/DASH, live network retries and arbitrary codec metadata preservation remain outside this experiment.

## 2. Frontload changes in ../frontload

- [x] Integrate mkv::progressive for already muxed sources. Insert an opaque recovery Void, checkpoint complete elements, seal unknown Segment size and rebuild indexes via copy. Test torn records and split boundaries.
- [x] Extend the frame muxer for independently arriving tracks and unknown duration. Persist track timing and source cursors.
- [x] Frontload provides owner and schema checks, verified checkpoint boundaries and bounded recovery pages. See [shared recovery tasks](../frontload/TASKS.md#portable-recovery-shared-by-abner-and-yt-download).
- [ ] Protect active downloads against concurrent edits. Allow descriptive edits on stopped downloads once the recovery tests below pass.
- [ ] Finish in place where possible. Set duration and Segment size, publish Cues and SeekHead, retire recovery slots and preserve provenance and spare room. Test overflow and interruption.
- [ ] Specify permanent BLAKE3 records separately from download checkpoints. Define per-track framing, leaf boundaries, root and codec coverage with versioned test vectors.
- [ ] Implement streaming hash, resumed hashing, corruption localisation, verify-hash and recursive CLI. Test tag edits, index moves, remux, truncation and transcode. Cover MKV first, then MP4/MOV.
- [ ] Migrate finalisation from the verified copy fallback to the in-place writer once available.

### Next milestone — portable recovery after metadata edits

The current single-input and paired writers still use application records in
Frontload slots. Keep the warning against editing partials until both paths
pass the following checks. Use [Abner’s ProRes pilot](../abner/docs/PORTABLE-PRORES.md)
as a reference for recovering when an editor reuses the reserved Void space.

#### Read old files before changing the writer

- [ ] Save reproducible v2 single-input and v3 paired fixtures. Verify resume and finish with the new reader, including fallback from a torn newest slot.
- [ ] Add a read-only probe for owner, schema, completion and playable duration where known. Inspect a copied partial without contacting the source or hashing the entire movie. Report whether media verification is still pending.
- [ ] Recognise Abner partials and direct the user to Abner. Reject unknown owners and unsupported schemas before opening for write or requesting a URL.
- [ ] Move new writes to Frontload’s `FLRECOV1` envelope. Keep the committed output boundary and digest in the envelope. Store source identity, overlap digest and next input cursor separately for each track. Exclude cookies, authorisation headers and expiring URLs.

#### Recover a stopped, edited movie

- [ ] Test an in-place title change, a track rename that moves Tracks, replacement of both front slots and a Tags element appended without a SeekHead update. Include an interrupted final Cluster.
- [ ] Evaluate Abner’s backup clusters for both writers. The paired muxer creates its own Clusters. The single-input writer copies source elements, so verify that any added recovery bytes leave its HTTP range cursor unchanged.
- [ ] Reconstruct in scratch space when ordinary verification fails. Verify the saved media and timing before accepting edits. Refuse altered packets, missing recovery data or a changed source overlap without modifying the supplied partial.
- [ ] Save changed fields in a separate recovery page. Carry the title, track names, languages, default and forced flags, global text tags and flat chapters across further checkpoints. Match tracks by stable identity and preserve untouched fields.
- [ ] Apply edits before publishing the indexed output. Test a second edit to the same field and an unrelated edit after another interruption. Define explicit deletion behaviour before treating absent tags as removals.

#### Acceptance tests

- [ ] Extend `tests/portable.py` and `tests/paired.py` to stop, edit with mkvpropedit, move to a fresh home directory, resume, kill, edit again and finish. Use only the partial and the fixture server. Check the final tags and chapters with ffprobe.
- [ ] Compare packet timestamps, payload hashes and decoded audio and video with an uninterrupted run. Verify a damaged packet still fails when the title also changed.
- [ ] Interrupt reconstruction and final publication. Simulate insufficient scratch space and an occupied destination. Confirm the last verified partial remains resumable and an existing destination stays byte-identical.
- [ ] Repeat the handoff on two physical Macs over a network volume. Record bytes reread, scratch space and time to first playable frame separately from full verification.

## 3. Native sources and scheduling

- [ ] Resolve authorised real URLs, select formats, scope headers and cookies, refresh signed requests and store safe identities only. Validate imported URLs before network access.
- [ ] Add HTTPS, persistent worker pool, backoff, stalled-range reassignment, adaptive sizing, bandwidth and global memory caps. Handle servers that ignore ranges.
- [x] Demux independent Matroska inputs and interleave by time. Check per-track overlap on resume.
- [x] Fetch finite unencrypted HLS and explicit DASH fragments with ordered Rust transfers. Test HLS MPEG-TS and DASH fragmented MP4 on loopback.
- [ ] Handle discontinuities, changing initialization sections and DASH range fragments. Validate refreshed format URLs.
- [ ] Test pause, relocation across network volumes, fresh-machine resume and reauthentication. Verify FFmpeg, mpv, VLC, QuickTime where supported and Switchblade. Document reopen behaviour.
- [ ] Benchmark against a single connection on identical footage and network conditions before tuning.

## 4. App and archive

- [x] Headless queue with atomic JSON replacement, bounded parallel jobs, pause, resume, cancel, retry, runner crash recovery and no-clobber publication, by move on volumes without hard links.
- [x] Add installed yt-dlp and native single-input fixture engines. Inspect formats, accept format and browser selectors and report transfer progress. See [README.md](README.md).
- [x] Read the configured yt-dlp archive via Python, handle overrides, check legacy IDs and support explicit redownload. Lock and append after publication. Retry failed recording offline.
- [x] Exercise live range resume, concurrent downloads, a killed runner, archive hits and destination collisions with isolated fixtures in `tests/manager.py`.
- [ ] Validate public HTTPS sites, authenticated browser sessions, standalone yt-dlp installs, cloud archive failures and concurrent external writers.
- [ ] Support native paired jobs, independent post-processing retries, and playback metrics.
- [x] Build Figleaf queue, inspector, shortcuts and preview. Exercise controls headlessly and inspect fresh offscreen captures.
- [x] Use yt-dlp simulation for extraction, Rust for transfer, pinned Frontload for MKV muxing, tags and checks, and ImageIO and AVFoundation for preview.
- [x] Display the public extraction metadata during transfer and verify the same JSON document inside the MKV. See `tests/streams.py`.
- [x] Add Chrome native messaging, profile selection, extension identity checks and duplicate feedback.
- [ ] Verify a signed-in Chrome download end to end and prepare a Web Store release.
- [ ] Explore Switchblade availability display and seek priority, Bonbon resume action and progressive MP4.

## Later release — YAML rules and automation

- [ ] Parse and validate `~/.config/yt-download/rules.yaml`. Test precedence, source versus output formats, path safety, reload errors and explain output.
- [ ] Queue hardware HEVC MP4 conversion, remux, Frontload checks and local script hooks. Preserve originals on failure and avoid duplicate actions on restart.
- [ ] Add Edit, Reveal and Reload actions and matched rules in the inspector. Verify offscreen.
