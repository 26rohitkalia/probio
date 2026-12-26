# Probio Verified Performance Report

All measurements below were collected on real `libngspice` solves and real binary/canvas pipelines (zero synthetic mocks).

- **Test Host:** Apple A18 Pro (6 physical cores), macOS (Apple Silicon), Rust 1.100.1 (`--release`), `libngspice` 47, Node.js V8
- **Reproduce Rust / `libngspice` benchmarks:**
  ```bash
  cargo build --release -p probio-sim-worker
  PROBIO_SIM_WORKER=./target/release/probio-sim-worker \
    cargo run --release -p probio-sim --example perf_report
  ```

---

## 1. Zero-Copy Binary Waveform IPC vs. ASCII JSON

### Worker `stdout` → Desktop (`PRB1` length-prefixed raw LE `f64` frames vs. `serde_json`)

| Dataset | Legacy JSON Size | Legacy JSON (Enc + Dec) | Binary `PRB1` Size | Binary `PRB1` (Enc + Dec) | Speedup | Size Reduction |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 100k samples × 4 traces | 9.22 MB | 43.72 ms | 4.00 MB | **1.57 ms** | **27.9×** | 2.30× |
| 1M samples × 4 traces | 92.18 MB | 316.34 ms | 40.00 MB | **22.92 ms** | **13.8×** | 2.30× |

### Desktop → WebView (`PRBW` 8-byte-aligned `tauri::ipc::Response` → zero-copy `Float64Array` vs. `JSON.parse`)

| Dataset | Legacy JSON Size | Legacy `JSON.parse` | Binary `PRBW` Size | Zero-Copy `Float64Array` View | Speedup |
| --- | ---: | ---: | ---: | ---: | ---: |
| 100k samples × 4 traces | 9.25 MB | 12.73 ms | 4.00 MB | **0.044 ms** | **290×** |
| 1M samples × 4 traces | 92.20 MB | 114.62 ms | 40.00 MB | **0.020 ms** | **5,767×** |

---

## 2. 120 fps Canvas Architecture (`scope_canvas.js` & `schematic_canvas.js`)

### Min-Max Pixel-Envelope Scope Bucketing (`1920 px` viewport, 4 channels, 1 ns switching spike injected)

| Waveform Size | Frame Decimation Time | Theoretical FPS | 1 ns Switching Spike Preserved | Plotted Envelope Points |
| --- | ---: | ---: | :---: | ---: |
| 100k samples × 4 ch | **0.74 ms / frame** | **1,348 FPS** | Yes (`48.0 V` exact) | 3,840 |
| 1M samples × 4 ch | **5.59 ms / frame** | **179 FPS** | Yes (`48.0 V` exact) | 3,840 |

### 2-Layer Offscreen Schematic Cache (225 components, 650 wires, 400 live KCL current-flow beads)

| Mode | Frame CPU Time | Speedup | Idle Animation CPU @ 60 Hz | Idle Animation CPU @ 120 Hz |
| --- | ---: | ---: | ---: | ---: |
| Legacy full-scene redraw | 0.0324 ms | 1.0× | 0.19% | 0.39% |
| 2-layer offscreen cache + dynamic overlay | **0.0040 ms** | **8.0×** | **0.02%** | **0.05%** |

---

## 3. Parallel Multi-Process `WarmWorkerPool` (`min(num_cpus - 1, 6)` = 5 Workers)

Real `libngspice` transient solves (`2N7002` RC-NMOS switching circuit, 10,000 points per run) comparing 1 sequential warm worker vs. 5 isolated warm worker processes in `WarmWorkerPool`:

| Verification Suite | Sequential (1 Worker) | Parallel (`WarmWorkerPool`, 5 Workers) | Speedup |
| --- | ---: | ---: | ---: |
| **27-Corner PVT Matrix** | 467.2 ms | **139.7 ms** | **3.35×** |
| **100-Run Monte Carlo** | 1,702.3 ms | **561.1 ms** | **3.03×** |

---

## 4. Unmodified Wild GitHub KiCad 8/9/10 Torture Suite

Automated end-to-end verification (parse → finite geometry → lossless CST property patch → SPICE netlist → live `libngspice` execution) across **6/6 (100%)** unmodified real-world open-source KiCad projects (see [MANIFEST.md](../crates/probio-sim/tests/wild_kicad_corpus/MANIFEST.md) for pinned repo URLs, commit SHAs, and licenses):

The suite runs a 2 ms transient on every project with the same settings as pressing Run in the app. The timings below are from an earlier run that used an operating point for the larger boards.

| Project | KiCad Version | Components | Nets | Parse | Deck Build | Live `libngspice` | Status |
| --- | --- | ---: | ---: | ---: | ---: | ---: | :---: |
| `01_kicad_sallen_key` | KiCad 9 (`20250114`) | 18 | 7 | 1.35 ms | 0.11 ms | 4.42 ms | PASS |
| `02_kicad_rectifier` | KiCad 9 (`20250114`) | 6 | 4 | 0.67 ms | 0.04 ms | 0.17 ms | PASS |
| `03_kicad_complex_hierarchy` (3 sheets) | KiCad 9 (`20250114`) | 119 | 52 | 5.31 ms | 0.38 ms | 1.88 ms | PASS |
| `04_kicad_multichannel_mixer` (5 sheets) | KiCad 9 (`20250114`) | 169 | 79 | 19.10 ms | 0.57 ms | 2.85 ms | PASS |
| `05_kicad_stickhub` | KiCad 10 (`20250901`) | 140 | 47 | 7.40 ms | 0.69 ms | 1.11 ms | PASS |
| `06_olimex_esp32_poe` (Commercial PoE) | KiCad 9 | 225 | 119 | 11.17 ms | 0.75 ms | 21.66 ms | PASS |
| **Total Pass Rate** | **KiCad 8/9/10** | **677** | **308** | — | — | — | **6/6 (100%)** |

---

## Board tools on slow cores

Whole commands of the release build, from start to finish, on two boards of 162 parts each: one with two
copper layers, one with six. The slow columns are the same machine with `taskpolicy -b`, which keeps the
program on throttled efficiency cores. That stands in for an old laptop. No 2015 MacBook Air was measured.

| Command | Two layers | on slow cores | Six layers | on slow cores |
|---|---:|---:|---:|---:|
| `probio impedance` | 0.2 s | 1.5 s | 0.1 s | 0.4 s |
| `probio emissions` | 0.1 s | 0.2 s | 0.1 s | 0.3 s |
| `probio pairs` | 0.5 s | 3.9 s | no pairs | |
| `probio crosstalk` | 1.0 s | 7.3 s | 1.0 s | 3.7 s |
| `probio heat` | 0.9 s | 6.5 s | 0.2 s | 0.9 s |
| `probio switching` | 2.4 s | 14.9 s | 1.2 s | 7.0 s |
| `probio supply` | 4.9 s | 30.5 s | 8.8 s | 54.8 s |
| `probio review --layout` | 3.3 s | 20.1 s | 6.9 s | 38.6 s |

`supply` and `switching` also try fixes and solve the board again for each, which the review leaves out.

A published board of twelve layers, 727 parts and 32 supplies takes 61 s for the whole review and 198 s for all of
`supply`, or 10 to 20 s for one chip, on fast cores. It needs up to 1.8 GB of memory for that. Crosstalk takes 7 s,
and every other tool answers within 5 s.
On more layers, nearly all time goes into the planes around the six supplies that the review solves. In the
app this work is done in the background, and the review shows each area as soon as it is judged.

### Where a full review spends its time

Sampled on a fast machine, `probio review --layout`. Shares are of the longest chain of work, so they say what a faster
solver would gain.

| Board | Before | Now | What dominates |
|---|---:|---:|---|
| USB hub, 2 layers, 140 parts | 51 s | 8.5 s | 98 % cross-sections of tracks (boundary elements) |
| Ethernet board, 2 layers, 225 parts | 5.3 s | 4.4 s | planes and tracks in similar parts |
| Module with many supplies, 8 layers | 89 s | 25 s | supply planes. Before: the search for spare capacitors |
| Module baseboard, 6 layers | 21 s | 21 s | 57 % supply planes, 14 % board temperature, 14 % pairs, 10 % switching loops |

On the hub 11,118 cross-sections were solved, of which 1,697 differ. The solver now keeps each one, for all tools and all runs of
the app. Results are the same to the last digit. The planes are what is left, see step 2 of the
[plan](CAPABILITY_PLAN.md).
