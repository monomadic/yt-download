# yt-download

A native Rust and Figleaf download manager for macOS. A partial MKV carries its own recovery information. Pause it, copy it to another Mac and open the copy in yt-download to continue. Losing the queue must never lose committed media.

## User experience

Send a page, link or selected tabs from Chrome, paste URLs or open a partial file. Show a compact multi-selection queue with thumbnails, formats, speed, ETA, destination and per-job pause, resume, cancel and retry. Distinguish playable time from received bytes. Space previews, Return opens, Command-R reveals. Cancel preserves partials unless explicitly discarded. Never silently overwrite.

A Chrome extension talks to an extension-ID-restricted native messaging helper. Return queued, duplicate or failure without activating the app. Send the page URL and profile choice. Prefer yt-dlp's local browser cookie integration, with site-scoped permissions if extension access proves necessary. Keep credentials, signed URLs and headers out of logs and media. Another machine may need sign-in. Treat imported files as untrusted. Show the source before contacting it and never accept embedded commands or destination paths.

## Responsibilities

- yt-dlp resolves metadata, formats, manifests and request context via JSON simulation. Keep it independently updatable. Prevent extraction from writing downloads, sidecars or archive entries. Select formats in Rust. Refresh expired URLs by re-extracting.
- Rust owns scheduling, HTTP ranges and finite HLS/DASH segments. No yt-dlp temporary download workflow. A small atomically replaced local queue file tracks jobs. Resume positions come from media. Live streams are outside the first release.
- Frontload owns container writing, padding, indexes and durable integrity. Keep site-specific data in yt-download. Start with MKV. Evaluate progressive MP4 separately.
- The only history is the configured yt-dlp download archive. No SQLite or mirrored history. Use a small Python helper in the selected yt-dlp environment to call `yt_dlp.parse_options()` with the same working directory and configuration arguments as the job. Return only the effective `download_archive` setting as JSON. Refresh on configuration changes. Distinguish a disabled archive from an unavailable helper, including standalone installations. Check current and legacy IDs, refresh after external edits and offer Download Again. Recheck under compatible locking and append the canonical ID once after the original is finalised and verified. On failure retry recording independently. Cloud sync cannot guarantee simultaneous cross-machine locking. An archive hit proves neither location nor quality. Respect disabled archives.

## Transfer and recovery

Start with six connections per job, 256 KiB early ranges, then 1–4 MiB, capped at 32 MiB outstanding. Measure before tuning. Fill the earliest gap first, recycle workers within the window, retry stalled ranges with backoff, honour throttling and validate Content-Range and body length. Bound global memory and concurrency, with bandwidth limits and playback priority. Fall back explicitly for sequential-only sources. For separate tracks schedule by presentation time, accounting for initialisation segments and discontinuities.

Receive out of order, publish in order. Hold speculative bytes in bounded memory. Commit complete clusters with synchronised tracks. Flush media before publishing the next of two checksummed generation records. Ignore bytes beyond the last sound checkpoint. Pause drains to a safe boundary. Transfer a paused file, never assume a live network copy is consistent.

Store version, incomplete flag, stable public page URL or extractor identity, selected representations, expected size and duration when known, source offsets or segment IDs per track, output boundary, playable time and integrity progress. Source and output offsets differ after remux. Store BLAKE3 of up to 4096 preceding source bytes per track. Compare size, duration and overlap on resume. This low-priority safeguard cannot detect all source changes. Preserve the file on mismatch.

## Frontload changes

Extend the Matroska writer to reserve recovery space alongside front Cues and tag padding, append complete clusters, publish checkpoints and reopen for append. Handle unknown duration, finalise duration and SeekHead, reclaim transient state and retain provenance. Protect recovery data from normal Void reuse while incomplete. Provide an opaque versioned record API with torn-write tests. Existing copy and verify are useful PoC fallbacks but aim to avoid a second full copy.

Add optional general-purpose BLAKE3 integrity. Specify canonical per-track encoded payload order, framing, track identification and codec configuration coverage. Exclude mutable tags, indexes and padding. Target 4 MiB logical leaves (8 KiB of digests per GiB) and a root. Hash during writing, resume at a leaf boundary and verify incrementally. Test ordinary edits, lossless remux, changed payloads and truncation. Distinguish unsupported, absent and damaged records. Provide hash and verify-hash APIs and CLI including recursive verification. Recompute for transcodes. This detects corruption without authenticating publishers. Explore MP4/MOV storage after MKV.

## Rules and automation in a later release

Defer the rules engine, conversion actions, scripts and related UI. The initial build needs no YAML dependency. The proposed file is `~/.config/yt-download/rules.yaml`. Offer Edit, Reveal and Reload, show matched actions in the inspector and support a headless explain command. Keep the last valid configuration on reload errors and report line numbers.

```yaml
defaults:
  directory: "~/Downloads"
  container: mkv
  connections: 6
  integrity: true

rules:
  - name: YouTube channels
    match:
      domain: [youtube.com, youtu.be]
    download:
      directory: "~/Movies/YouTube/{channel}"
      filename: "{upload_date} - {title}"

  - name: WebM to HEVC
    match:
      source_container: webm
    convert:
      container: mp4
      video: hevc
      audio: aac
      hardware: true
      keep_original: true

  - name: Import
    match:
      domain: [vimeo.com]
    complete:
      command: ["~/.config/yt-download/import.sh", "{filepath}"]
```

Match host or subdomain on label boundaries, extractor, size, codecs, source and output container separately. Require all conditions, allow alternatives within lists. Apply defaults then matching rules in file order, later fields win, explicit overrides last. Freeze each job's plan. Sanitise path substitutions and pass arguments directly without shell evaluation. Only local trusted configuration defines scripts.

Route before transfer. After original verification queue optional remux or transcode separately. Check Frontload policy and verify new output before considering removal of an original. Keep originals by default and always on failure. Run completion hooks after successful processing. Persist stage status so conversion can retry without downloading again.

## Evidence required

Start with generated audiovisual media over loopback. Then test permitted real-world extraction, separate tracks, network storage and a second Mac. Measure time to first playable frame, throughput versus one connection, peak memory, lost work and finalisation cost. Check players individually. Later Switchblade can show the playable boundary and request seek priority.

