# Inline preview performance

On an Apple M4 Pro, the cached preview reduced average Metal time per redraw by 30% and median redraw latency by 21%. The process CPU average rose by 1.34 percentage points. The runs show a consistent GPU improvement and no reliable whole-process CPU saving.

| Measurement | Original | Cached |
| --- | ---: | ---: |
| Process CPU, 100% per core | 25.08% | 26.42% |
| UI thread CPU during redraw, 100% per core | 8.66% | 7.62% |
| Mean UI layout CPU | 0.556 ms | 0.086 ms |
| Mean UI redraw CPU, including layout | 2.65 ms | 2.32 ms |
| Mean Metal time per redraw | 5.23 ms | 3.64 ms |
| Metal time as a fraction of elapsed time | 17.05% | 11.96% |
| Mean redraw to GPU completion | 8.57 ms | 6.75 ms |
| Median redraw to GPU completion | 7.99 ms | 6.30 ms |
| 95th percentile | 13.94 ms | 11.42 ms |
| 99th percentile | 17.32 ms | 14.75 ms |
| 95th percentile on queue updates | 11.63 ms | 9.51 ms |
| Fresh video frames per second | 29.98 | 29.98 |
| Redraws / fresh video frames | 2,089 / 1,920 | 2,106 / 1,920 |

## What changed

The baseline used yt-download `139fdd4` with the sibling Figleaf checkout at `4206ccd`. The optimized build pins Figleaf `ccd429f`. Its cached base holds the queue artwork, static rows, caption, inspector and window controls. The live Figleaf canvas contains the movie, transport, transfer rows’ progress and total speed. A decoder tick reuses layout and the static hit map. Input and controller changes rebuild the layout. Figleaf compares the resulting base canvas and tracks the target dimensions, scale and clear color before refreshing the texture. A progress-only change can therefore leave the texture untouched. The base rendered once in each measured playback session, during warmup.

The window initializes the pipelines before the first-frame autoplay check. A 2080 × 1280 BGRA base texture costs about 10.2 MiB, plus the extra renderer’s resources. Queue-only, poster, audio-only and fullscreen frames use the direct drawing path. The decoder and its output resolution are unchanged.

## Method

Eight paired release runs alternated which binary ran first. Each used two seconds of playback warmup and eight seconds of measurement. The 1040 × 640 point preview at 2× showed the six example downloads from the app’s capture fixtures, with job 4 selected, metadata and transport visible. Two queue rows received synthetic progress updates every 300 ms. Both binaries played the same local 16-second 1280 × 720, 30 fps H.264 test pattern with synthetic AAC audio through libmpv using its null audio output. The harness polled the player at the app’s 8 ms delay and rendered when playback or queue state changed. A single offscreen target was reused. PNG readback ran outside the measured interval.

The harness sampled process and UI thread CPU clocks. Process time includes libmpv and the rendering threads. The redraw sample starts before view construction and ends after submission. A temporary wgpu-hal 30.0.2 Metal completion callback recorded GPUStartTime and GPUEndTime for the command buffers of each submission. GPU time sums the union of their intervals per redraw. The percentage measures this workload’s Metal execution time relative to wall time. It excludes other programs and video decoder engines. Redraw latency runs from view construction through the last GPU end timestamp. The benchmark excludes network transfers, the real download controller, window presentation and display synchronization.

Percentages use total time across runs. Latency statistics pool individual redraws. Each run advanced eight seconds and delivered 240 fresh frames. Progress changes can share a redraw with a new video frame. The mean interval between fresh frames was 33.34 ms in each build, with a 95th percentile of 42.03 ms before and 42.14 ms after. All eight before/after pairs produced identical pixels when recaptured at the same decoder frame, timestamp and queue state.

## Variation across runs

CPU varied with the machine under load. It fell in three pairs and rose in five. GPU time and average redraw latency fell in all eight. The data do not isolate the cause of the CPU variation.

| Pair | Process CPU before / after | Metal duty before / after | Mean redraw ms before / after |
| --- | ---: | ---: | ---: |
| 1 | 19.42% / 25.73% | 16.55% / 10.77% | 7.53 / 6.11 |
| 2 | 25.65% / 32.57% | 15.06% / 11.30% | 8.16 / 7.37 |
| 3 | 33.34% / 23.55% | 19.66% / 13.55% | 10.31 / 6.96 |
| 4 | 15.46% / 28.17% | 18.51% / 13.14% | 7.57 / 7.46 |
| 5 | 28.43% / 31.49% | 17.94% / 13.85% | 9.28 / 7.90 |
| 6 | 22.99% / 22.74% | 16.15% / 12.51% | 8.17 / 6.21 |
| 7 | 32.16% / 23.21% | 15.98% / 10.22% | 9.46 / 5.88 |
| 8 | 23.18% / 23.88% | 16.52% / 10.34% | 8.02 / 6.09 |
