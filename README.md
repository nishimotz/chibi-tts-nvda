# chibi-tts-nvda

Experimental independent NVDA speech synthesizer add-on powered by [chibi-runtime](https://github.com/simulacra-inc/chibi-runtime) (`chibi-tts` + `chibi-yomi`).

Everything runs locally and offline inside a single **~9.4 MiB `.nvda-addon`** (DLL + int4 models + English word dictionary) with no PyTorch or ONNX Runtime dependency.

> **Status**: Early experimental prototype (`0.1.0-dev`). Suitable for source sharing, evaluation, and feedback — **not yet recommended as a daily-driver replacement for end users**.

## Layout

- `native/chibi_tts_capi/` — Minimal Rust `cdylib` C ABI wrapper exposing `chibi_tts_create`, `chibi_tts_destroy`, `chibi_tts_sample_rate`, `chibi_tts_voice_count`, `chibi_tts_voice_name`, `chibi_tts_add_word`, `chibi_tts_synthesize_i16`, `chibi_tts_debug_phonemes`, `chibi_tts_free_i16`, and `chibi_tts_free_string`.
  - Ports `js/frontend.js` (`devoice-v2`, `modelInput`, `finished`, `sentences`, `shorter`) and `js/tts.mjs` (`limitPeak` at `0.99`) from `chibi-runtime`.
- `addon/manifest.ini` — NVDA add-on manifest (`minimumNVDAVersion = 2025.1`, `lastTestedNVDAVersion = 2026.3`).
- `addon/synthDrivers/chibiTts.py` — NVDA `SynthDriver` using `ctypes`, `nvwave.WavePlayer`, background worker thread, generation-counter `cancel()`, and `IndexCommand` / `BreakCommand` / `RateCommand` / `PitchCommand` / `VolumeCommand`.
- `addon/synthDrivers/chibiTtsLib/` — Build output directory for `chibi_tts_capi.dll` and `models/` (gitignored).
- `vendor/chibi-runtime/` — Git submodule pinned to `simulacra-inc/chibi-runtime`.
- `download_models.py` — Downloads and SHA-256-verifies `chibi-tts`, `chibi-yomi`, and `words.tsv` using the pinned revisions in `vendor/chibi-runtime/js/catalog.mjs`.
- `bench_synth.py` — Measures synthesis latency and writes sample WAV files to `dist/bench/`.
- `build_addon.py` — Packages `addon/` into `dist/chibiTts-<version>.nvda-addon`.

## Prerequisites

- Windows x64 (NVDA 2026.3+ 64-bit; tested on NVDA 2026.3.3jp AMD64)
- Rust toolchain (`x86_64-pc-windows-msvc`, tested with `rustc 1.101.0` / `cargo 1.101.0`)
- Python 3.11+ (stdlib only)

## Build & Package

```powershell
git clone --recurse-submodules <repo-url>
cd chibi-tts-nvda

# 1. Build the native C ABI DLL
cargo build --release --manifest-path native\chibi_tts_capi\Cargo.toml
Copy-Item native\chibi_tts_capi\target\release\chibi_tts_capi.dll addon\synthDrivers\chibiTtsLib\

# 2. Download and SHA-256-verify models (default: int4, ~10 MB)
python download_models.py

# 3. (Optional) Run latency benchmark and emit WAV samples under dist\bench\
python bench_synth.py

# 4. Package the add-on into dist\chibiTts-0.1.0-dev.nvda-addon
python build_addon.py
```

Note: During development, `CHIBI_TTS_MODEL_DIR` can override the model directory.

## Current Package Size (`int4`)

| File | Uncompressed | Compressed (`.nvda-addon`) |
| --- | ---: | ---: |
| `manifest.ini` | 354 B | 231 B |
| `synthDrivers/chibiTts.py` | 9,834 B | 3,037 B |
| `synthDrivers/chibiTtsLib/chibi_tts_capi.dll` | ~589 KB | ~256 KB |
| `synthDrivers/chibiTtsLib/models/chibi-tts-int4.gguf` | 3,100,096 B | ~3.01 MB |
| `synthDrivers/chibiTtsLib/models/chibi-yomi-int4.gguf` | 6,764,960 B | ~6.48 MB |
| `synthDrivers/chibiTtsLib/models/words.tsv` | 193,974 B | ~65 KB |
| **Total** | **~10.16 MiB** | **~9.36 MiB** |

Model initialization takes ~36–43 ms (24 kHz output, voices: `yamato`, `mio`).

## Known Limitations

- **Latency on Windows x86_64**: `chibi-runtime`'s SIMD kernels in `crates/core` currently target `wasm32` only. Native Windows x86_64 runs the scalar fallback (~1.2×–3.8× real time on initial benchmarks; roughly 0.2–1.3 s per short utterance), whereas WebAssembly SIMD runs 47×–103× real time on Apple M5 Chrome.
- **Screen-reader reading behavior**: Single-character announcements (`CharacterModeCommand`), symbols/punctuation, URLs, and integration with `nvdajp` dictionaries are not yet tuned or verified.
- **Architecture**: Currently targets x64 Windows only (`addon/synthDrivers/chibiTtsLib/chibi_tts_capi.dll`).
- **Model maturity**: `chibi-tts`, `chibi-yomi`, and `chibi-runtime` are newly released (December 2026); model formats and APIs may change.

## Roadmap

- [ ] Profile `chibi-yomi` vs `chibi-tts` time breakdown on Windows x86_64
- [ ] Add x86_64 SIMD (SSE/AVX2/FMA) kernels in `chibi-core` for snappy screen-reader latency
- [ ] Improve single-character, symbol, and English mixed-text handling
- [ ] Evaluate optional `libkuraji` (OpenJTalk/MeCab) frontend feeding `layer1`
- [ ] Add GitHub Actions workflow for reproducible `.nvda-addon` builds

## License & Credits

- This repository's code is licensed under the **Apache License 2.0** (see [LICENSE](LICENSE)).
- Built on top of:
  - [simulacra-inc/chibi-runtime](https://github.com/simulacra-inc/chibi-runtime) (Apache-2.0)
  - [simulacra-inc/chibi-tts](https://github.com/simulacra-inc/chibi-tts) (Apache-2.0)
  - [simulacra-inc/chibi-yomi](https://github.com/simulacra-inc/chibi-yomi) (Apache-2.0)
- Note on NVDA compatibility: NVDA itself is licensed under GPLv2+. If redistributing compiled binaries together with NVDA, review Apache-2.0 / GPLv3 licensing obligations.
