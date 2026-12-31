# Decoder and texture upload benchmark

The cached preview in yt-download `71d38fc` with Figleaf `ccd429f` is the baseline.
Both builds use the same source file, output resolution, queue and static UI
cache. The optimized build uses Figleaf `777d854` and requests one zimg conversion thread.

Process CPU fell from 30.55% to 19.00% of one core (37.8% lower).
Process and redraw CPU both fell in all eight pairs. Mean Metal execution
rose by 0.196 ms per redraw, with increases in five pairs. The reusable
upload path submits an extra buffer-to-texture transfer before drawing.
The experiment does not isolate the cause of the GPU timing difference.
All eight matched captures were pixel-identical.

| Measurement | Previous cached preview | Optimized preview |
| --- | ---: | ---: |
| Process CPU, 100% per core | 30.55% | 19.00% |
| UI thread CPU spent on redraws | 8.70% | 3.39% |
| Mean UI CPU per redraw | 2.643 ms | 1.026 ms |
| Mean Metal execution per redraw | 2.712 ms | 2.908 ms |
| Metal execution time / elapsed time | 8.93% | 9.62% |
| Mean redraw through GPU completion | 6.16 ms | 4.21 ms |
| Median redraw through GPU completion | 5.89 ms | 3.77 ms |
| 95th percentile | 10.72 ms | 7.74 ms |
| 99th percentile | 13.48 ms | 9.85 ms |
| Slowest redraw | 20.00 ms | 14.15 ms |
| Redraws over 33.33 ms | 0 | 0 |
| Fresh video frames | 1920 | 1920 |
| Fresh frames per second | 29.98 | 29.98 |
| 95th percentile between fresh frames | 42.30 ms | 40.78 ms |
| Total redraws | 2108 | 2119 |

## What changed

Previously libmpv wrote into a temporary vector. Constructing the shared
image copied those pixels. Figleaf then copied and premultiplied the whole
frame before asking wgpu to upload it. Sampling the baseline at 1 ms intervals
located the additional staging copy inside wgpu's queue write. Much of the
decoder thread's elapsed time inside libmpv was spent waiting for playback
timing. CPU clocks exclude that wait.

The decoder now renders directly into shared RGBA storage. It keeps up to
three reusable buffers, checks for exclusive access before writing, and
allocates fresh storage if readers hold all three. It still sets alpha
because libmpv leaves that byte unspecified. Figleaf borrows opaque bytes,
preserves the premultiplication path for translucent pixels and keeps a
retired texture and bind group for same-size replacements.

For repeated large aligned images, Figleaf copies into one mapped upload
buffer and schedules the transfer to the texture. It polls without waiting
and falls back to the normal queue upload if the buffer is busy. This path
still transfers pixels to the GPU. At 1280 × 720, each full RGBA frame is
3,686,400 bytes. Eliminating two full copies at 30 fps avoids 221 MB/s of
copied payload. This estimate excludes cache effects and the remaining upload.

## Choosing the conversion thread count

The thread sample also found libmpv using zimg workers for color conversion
and scaling. Requesting one thread limits this stage only. VideoToolbox,
audio, the decoder and the rendering thread keep their own scheduling.
If libmpv lacks the option, playback proceeds with its defaults.

A separate eight-pair comparison with just the storage and upload changes
reduced redraw CPU from 2.67 to 1.23 ms. Total CPU moved from 30.82% to
29.92%, with six wins. Mean Metal time rose from 4.74 to 5.24 ms in that
set. The variation in system load makes comparisons across different
sets unreliable. The main table uses a fresh baseline paired with the
complete change.

I screened the scaling options with the new buffers using automatic, one,
two, two, one and automatic threads in that order. Each setting ran twice
per source. The figures below are the two raw process CPU percentages.
The preview was capped at 1280 × 720 throughout.

| Input and measured duration per run | Automatic | One | Two |
| --- | ---: | ---: | ---: |
| 720p30, 3 s | 24.20 / 26.70 | 18.11 / 14.61 | 19.34 / 21.40 |
| 1080p60, 4 s | 49.51 / 65.53 | 28.95 / 32.71 | 42.88 / 48.37 |

All six 720p runs delivered 90 fresh frames. The 1080p runs delivered
240 or 241, depending on the polling boundary. The held reference video
pixels matched across all settings for each source. Some 60 fps captures
included one more simulated progress tick, so the comparison there used
only the movie rectangle.

## CPU profile

Separate instrumented runs measured mean CPU time in microseconds on the
thread executing each step. Image preparation also sees small UI images.
The libmpv call excludes other decoder threads and hardware decoding.
One conversion thread moves scaling onto the caller, so its time alone
cannot measure total decoding cost.
These samples are diagnostic and do not contribute to the table above.

| Step | Before, µs | After, µs |
| --- | ---: | ---: |
| Acquire decoder storage and set up output | 41.76 (237 calls) | 0.92 (235 calls) |
| libmpv software render call on the calling thread | 510.84 (236 calls) | 3951.06 (236 calls) |
| Set video alpha | 392.69 (236 calls) | 439.32 (236 calls) |
| Publish shared image | 148.44 (236 calls) | 0.47 (236 calls) |
| Select or create texture and check budget | 92.90 (245 calls) | 3.47 (244 calls) |
| Duplicate pixels before premultiplication | 162.51 (245 calls) | — |
| Premultiply or verify opacity | 986.60 (245 calls) | 172.13 (244 calls) |
| Standard queue upload | 697.75 (245 calls) | 100.63 (8 calls) |
| Reusable upload including copy submission | — | 460.94 (236 calls) |

## Matched runs

Apple M4 Pro, release builds. Run order alternated between pairs. Each run used
two seconds of warmup and eight measured seconds. The same 720p30 H.264
test pattern with synthetic AAC audio played through libmpv with null audio.
Six queue rows and the transport were visible. Two simulated transfers
updated every 300 ms. The app polled at its 8 ms interval and redrew on new
player state or queue changes. The target was 2080 × 1280 pixels offscreen.

The [previous benchmark](preview-performance.md) describes the clocks and
Metal completion probes. Each percentage here uses total elapsed time across
runs. Redraw times pool all redraws. Process CPU includes playback and UI
threads. Metal duty measures the union of GPU intervals for the app's
command buffers per redraw. Presentation, display synchronization, live
network activity and the download controller are excluded. Screenshots were
read back after timing, using the same held first frame and playback time.

| Pair | CPU before / after | Mean UI CPU ms before / after | Metal ms before / after | Redraw p95 ms before / after |
| --- | ---: | ---: | ---: | ---: |
| 1 | 34.23% / 17.38% | 2.97 / 0.98 | 5.15 / 4.79 | 13.89 / 9.46 |
| 2 | 34.64% / 21.11% | 3.05 / 1.16 | 2.56 / 3.64 | 9.57 / 9.10 |
| 3 | 26.88% / 21.08% | 2.32 / 1.13 | 2.43 / 2.40 | 8.63 / 6.02 |
| 4 | 31.43% / 20.54% | 2.72 / 1.10 | 2.35 / 2.64 | 8.48 / 6.68 |
| 5 | 29.84% / 21.78% | 2.61 / 1.19 | 2.48 / 2.72 | 10.05 / 6.32 |
| 6 | 24.07% / 9.34% | 2.00 / 0.48 | 2.52 / 2.50 | 9.91 / 5.65 |
| 7 | 33.22% / 22.20% | 2.91 / 1.19 | 2.14 / 2.30 | 8.67 / 5.46 |
| 8 | 30.12% / 18.59% | 2.59 / 0.98 | 2.09 / 2.30 | 7.92 / 5.51 |
