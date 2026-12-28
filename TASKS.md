# yt-download implementation

See [PROPOSAL.md](PROPOSAL.md) for the product and ownership boundaries. Checked items below apply only to the stated experiment.

## 1. Portable MKV experiment

- [x] Resolve a local HTTP MKV through installed yt-dlp in simulation mode with user config isolated.
- [x] Fetch 256 KiB ranges using six worker slots and a bounded twelve-chunk rolling window. Force a delayed range and check ordered output.
- [x] Store two alternating checksummed records in existing zero-filled front Void space. Record URL, size, committed length, 4 KiB overlap digest and BLAKE3 chunk hashes.
- [x] Decode audio and video from partial files at 10%, 25% and 75% targets.
- [x] Move a partial, corrupt its newest checkpoint, append junk and recover from the previous checkpoint. Reject local corruption and altered source overlap.
- [x] Kill a live process after its first checkpoint and resume in another process.
- [x] Finalise to a separate file through Frontload's verified MKV copy, check policy and compare decoded frames with the source.
- [ ] Test malformed ranges, short reads, timeouts, disk exhaustion, both slots damaged, interrupted initial creation and concurrent opens. Enforce exclusive writer ownership.
- [ ] Compare every encoded packet to the original fixture independently. Measure startup, memory, throughput and redundant bytes.

### Reproduce

Use sibling ../frontload, Cargo, Python 3, yt-dlp and FFmpeg with libx264. The test binds an ephemeral loopback port, generates 24 seconds of test video and silent AAC, and cleans its temporary directory.

```sh
cargo build --locked
python3 tests/portable.py
cargo clippy --locked -- -D warnings
```

The CLI supports only http://127.0.0.1:PORT/media.mkv fixtures from 256 KiB through 50 MiB with a sufficiently large zero-filled front Void and an existing index. Start with `yt-download start URL FILE PERCENT`, continue with `yt-download resume FILE`, then use `yt-download finish FILE OUTPUT`. The first chunk is mandatory and targets round up to whole chunks. Each checkpoint covers raw source ranges, possibly ending mid-cluster. Recovery rehashes the full prefix. Keep partials away from tag editors that reuse Void space. The final copy has no guaranteed permanent integrity record.

Observed in the first full run with yt-dlp and process termination:

| Target | Committed bytes | Decoded video frames | Decoded audio frames |
|---|---:|---:|---:|
| 10% | 786432 | 72 | 137 |
| 25% | 1835008 | 160 | 309 |
| 75% | 5505024 | 455 | 885 |

All 1,701 decoded frames matched after finalisation and after kill/resume. This tests FFmpeg opening a static prefix on one Mac. A growing file, real site, independent computer and native playback remain unverified.

## 2. Frontload changes in ../frontload

- [ ] Audit the Matroska muxer and reserve_for. Add a writer that creates its own front space for recovery, Cues and editable tags, even for unknown duration.
- [ ] Expose flush-to-complete-cluster, opaque dual-slot checkpoint, restore and append APIs. Persist track timing and source cursors. Protect incomplete files from edits, test torn writes and bound untrusted record sizes.
- [ ] Finish in place where possible. Set duration and Segment size, publish Cues and SeekHead, retire recovery slots and preserve provenance and spare room. Test overflow and interruption.
- [ ] Specify permanent BLAKE3 records separately from download checkpoints. Define per-track framing, leaf boundaries, root and codec coverage with versioned test vectors.
- [ ] Implement streaming hash, resumed hashing, corruption localisation, verify-hash and recursive CLI. Test tag edits, index moves, remux, truncation and transcode. Cover MKV first, then MP4/MOV.
- [ ] Replace the experimental Void and second-copy path in yt-download with the shared APIs.

## 3. Native sources and scheduling

- [ ] Resolve authorised real URLs, select formats, scope headers and cookies, refresh signed requests and store safe identities only. Validate imported URLs before network access.
- [ ] Add HTTPS, persistent worker pool, backoff, stalled-range reassignment, adaptive sizing, bandwidth and global memory caps. Handle servers that ignore ranges.
- [ ] Demux separate video/audio and interleave by time. Implement finite HLS and DASH with initialisation and discontinuity handling. Check per-track overlap on refresh where cheap.
- [ ] Test pause, relocation across network volumes, fresh-machine resume and reauthentication. Verify FFmpeg, mpv, VLC, QuickTime where supported and Switchblade. Document reopen behaviour.
- [ ] Benchmark against a single connection on identical footage and network conditions before tuning.

## 4. App and archive

- [ ] Persist a multi-job queue atomically. Implement pause, resume, cancel, retry, collision protection and independent post-processing failures.
- [ ] Query yt-dlp through a Python helper for the effective archive path. Test configuration overrides, disabled archives and standalone binaries without an importable module. Limit JSON output to the archive setting.
- [ ] Use the configured yt-dlp archive directly. Test external additions, legacy IDs, locked append, disabled archives, offline cloud storage, failures and explicit redownload with isolated fixtures.
- [ ] Build Figleaf queue, inspector, shortcuts and preview. Exercise controls headlessly and inspect fresh offscreen captures.
- [ ] Add Chrome native messaging, profile selection and duplicate feedback. Test isolated browser authentication, extension identity and credential redaction.
- [ ] Explore Switchblade availability display and seek priority, Bonbon resume action and progressive MP4.

## Later release — YAML rules and automation

- [ ] Parse and validate `~/.config/yt-download/rules.yaml`. Test precedence, source versus output formats, path safety, reload errors and explain output.
- [ ] Queue hardware HEVC MP4 conversion, remux, Frontload checks and local script hooks. Preserve originals on failure and avoid duplicate actions on restart.
- [ ] Add Edit, Reveal and Reload actions and matched rules in the inspector. Verify offscreen.
