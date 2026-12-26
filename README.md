# chibi-tts-nvda

Experimental independent NVDA speech synthesizer add-on powered by [chibi-runtime](https://github.com/simulacra-inc/chibi-runtime) (`chibi-tts` + `chibi-yomi`).

Everything runs locally and offline inside a single **~9.4 MiB `.nvda-addon`** (DLL + int4 models + English word dictionary) with no PyTorch or ONNX Runtime dependency.

> **Status**: Experimental prototype (`0.1.1`). Suitable for evaluation, feedback, and testing — **not yet recommended as a daily-driver replacement for end users**.

## Layout

- `native/chibi_tts_capi/` — Minimal Rust `cdylib` C ABI wrapper exposing `chibi_tts_create`, `chibi_tts_destroy`, `chibi_tts_sample_rate`, `chibi_tts_voice_count`, `chibi_tts_voice_name`, `chibi_tts_voice_anchor_hz`, `chibi_tts_add_word`, `chibi_tts_synthesize_i16`, `chibi_tts_debug_phonemes`, `chibi_tts_free_i16`, and `chibi_tts_free_string`.
  - Ports `js/frontend.js` (`devoice-v2`, `modelInput`, `finished`, `sentences`, `shorter`) and `js/tts.mjs` (`limitPeak` at `0.99`) from `chibi-runtime`.
  - Trims leading/trailing silence below `-45 dB` (`10 ms` lead / `25 ms` trail margins, `3 ms` linear edge fades) per utterance before Sonic stretching.
  - Calibrates a fixed per-voice log-F0 anchor at load time (`yamato`: ~160.2 Hz, `mio`: ~430.1 Hz) so lowering `inflection` flattens all utterances toward the same voice-specific pitch.
  - Includes `src/sonic.rs`, a zero-dependency pure-Rust port of Bill Cox's [Sonic Library](https://github.com/waywardgeek/sonic) (Apache-2.0). Synthesis runs at `speed = 1.0` inside `chibi-tts` so consonants never collapse to 1 frame, then applies pitch-preserving Sonic time stretching for any requested speed (`0.25x–6.0x`).
  - Includes `examples/profile.rs` (`chibi-yomi` vs `chibi-tts` latency breakdown) and `examples/check_speed.rs` (phoneme duration collapse diagnostics).
- `native/patches/chibi-runtime-x86_64-simd.patch` — Runtime-dispatched, bit-exact x86_64 SIMD patch for `chibi-core` (`SSSE3`/`SSE4.1` `Q4_1` dot product, `SSE2` input rounding & `layer_norm`, `AVX2` `linear` & `gelu`). Proposed upstream in [simulacra-inc/chibi-runtime#14](https://github.com/simulacra-inc/chibi-runtime/issues/14).
- `native/patches/chibi-runtime-pitch-anchor.patch` — Adds `Model::synthesize_with_anchor` to `crates/tts/src/model.rs` for fixed per-voice `pitch_range` anchoring.
- `addon/manifest.ini` — NVDA add-on manifest (`minimumNVDAVersion = 2026.1`, `lastTestedNVDAVersion = 2026.3`).
- `addon/synthDrivers/chibiTts.py` — NVDA `SynthDriver` using `ctypes`, `nvwave.WavePlayer` (`100 ms` chunked feeding), long-text pre-chunking (max `70` chars), background worker thread, generation-counter `cancel()`, diagnostic logging, and `IndexCommand` / `BreakCommand` / `RateCommand` / `PitchCommand` / `VolumeCommand`.
- `addon/synthDrivers/chibiTtsLib/` — Build output directory for `chibi_tts_capi.dll` and `models/` (gitignored).
- `vendor/chibi-runtime/` — Git submodule pinned to `simulacra-inc/chibi-runtime`.
- `download_models.py` — Downloads and SHA-256-verifies `chibi-tts`, `chibi-yomi`, and `words.tsv` using the pinned revisions in `vendor/chibi-runtime/js/catalog.mjs`.
- `bench_synth.py` — Measures synthesis latency and writes sample WAV files to `dist/bench/`.
- `build_addon.py` — Packages `addon/` into `dist/chibiTts-<version>.nvda-addon`.

## Prerequisites

- Windows x64 (NVDA 2026.1+ 64-bit; tested on NVDA 2026.3.3jp AMD64)
- Rust toolchain (`x86_64-pc-windows-msvc`, tested with `rustc 1.101.0` / `cargo 1.101.0`)
- Python 3.11+ (stdlib only)

## Build & Package

```powershell
git clone --recurse-submodules <repo-url>
cd chibi-tts-nvda

# 1. Apply the patches to vendor/chibi-runtime
git -C vendor\chibi-runtime apply ..\..\native\patches\chibi-runtime-x86_64-simd.patch
git -C vendor\chibi-runtime apply ..\..\native\patches\chibi-runtime-pitch-anchor.patch

# 2. Build the native C ABI DLL
cargo build --release --manifest-path native\chibi_tts_capi\Cargo.toml
Copy-Item native\chibi_tts_capi\target\release\chibi_tts_capi.dll addon\synthDrivers\chibiTtsLib\

# 3. Download and SHA-256-verify models (default: int4, ~10 MB)
python download_models.py

# 4. (Optional) Run latency benchmark and emit WAV samples under dist\bench\
python bench_synth.py

# 5. Package the add-on into dist\chibiTts-0.1.1.nvda-addon
python build_addon.py
```

Note: During development, `CHIBI_TTS_MODEL_DIR` can override the model directory.

## Current Package Size (`int4`, signed DLL)

| File | Uncompressed | Compressed (`.nvda-addon`) |
| --- | ---: | ---: |
| `manifest.ini` | 350 B | 225 B |
| `LICENSE` + `NOTICE` | ~12 KB | ~4 KB |
| `synthDrivers/chibiTts.py` | ~15 KB | ~5 KB |
| `synthDrivers/chibiTtsLib/chibi_tts_capi.dll` (signed) | 643,192 B | ~284 KB |
| `synthDrivers/chibiTtsLib/models/chibi-tts-int4.gguf` | 3,100,096 B | ~3.01 MB |
| `synthDrivers/chibiTtsLib/models/chibi-yomi-int4.gguf` | 6,764,960 B | ~6.48 MB |
| `synthDrivers/chibiTtsLib/models/words.tsv` | 193,974 B | ~65 KB |
| **Total** | **~10.7 MiB** | **~9.39 MiB** |

Model initialization (including per-voice pitch anchor calibration) takes ~350–620 ms (24 kHz output, voices: `yamato`, `mio`).

## Known Limitations

- **Latency on Windows x86_64**: Upstream `chibi-runtime` currently optimizes `crates/core` for `wasm32` only. With `native/patches/chibi-runtime-x86_64-simd.patch` applied, bit-exact (`max_diff=0`, `SNR=inf dB`) synthesis on AMD Ryzen 7 PRO 3700U improves from ~1.2×–3.8× RT (scalar) to **~8×–16× RT** (~36–86 ms for short phrases, ~248–333 ms for 3-sentence `x2.5` speech). Further speedup (e.g. AVX2 `Q4` tuning or multithreading) is still possible.
- **Screen-reader reading behavior**: Single-character announcements (`CharacterModeCommand`), symbols/punctuation, URLs, and integration with `nvdajp` dictionaries are not yet tuned or verified.
- **Architecture**: Currently targets x64 Windows only (`addon/synthDrivers/chibiTtsLib/chibi_tts_capi.dll`).
- **Model maturity**: `chibi-tts`, `chibi-yomi`, and `chibi-runtime` are newly released (December 2026); model formats and APIs may change.

## Roadmap

- [x] Profile `chibi-yomi` vs `chibi-tts` time breakdown on Windows x86_64
- [x] Add bit-exact runtime-dispatched x86_64 SIMD patch (`native/patches/chibi-runtime-x86_64-simd.patch`)
- [x] Open upstream discussion for x86_64 SIMD support ([simulacra-inc/chibi-runtime#14](https://github.com/simulacra-inc/chibi-runtime/issues/14))
- [x] Pitch-preserving Sonic speech rate, per-voice pitch anchor, silence trimming, long-text pre-chunking, and `100 ms` chunked `WavePlayer.feed()`
- [ ] Upstream PR to `simulacra-inc/chibi-runtime` if accepted
- [ ] Improve single-character, symbol, and English mixed-text handling
- [ ] Evaluate optional `libkuraji` (OpenJTalk/MeCab) frontend feeding `layer1`
- [ ] Add GitHub Actions workflow for reproducible `.nvda-addon` builds

## Code Signing

Authenticode code signing for the release binary (`synthDrivers/chibiTtsLib/chibi_tts_capi.dll`) is provided by **Shuaruta Inc. (株式会社シュアルタ)**.

## License & Credits

- The native C ABI wrapper (`native/chibi_tts_capi/`) and models are licensed under the **Apache License 2.0** (see [LICENSE](LICENSE) and [NOTICE](NOTICE)).
- `addon/synthDrivers/chibiTts.py` integrates with NVDA (`GPL-2.0-or-later`) and is licensed under **GPL-3.0-or-later** for compatibility with Apache-2.0 native components and model weights.
- Built on top of:
  - [simulacra-inc/chibi-runtime](https://github.com/simulacra-inc/chibi-runtime) (Apache-2.0)
  - [simulacra-inc/chibi-tts](https://github.com/simulacra-inc/chibi-tts) (Apache-2.0)
  - [simulacra-inc/chibi-yomi](https://github.com/simulacra-inc/chibi-yomi) (Apache-2.0)
  - [waywardgeek/sonic](https://github.com/waywardgeek/sonic) (Apache-2.0, ported to Rust in `native/chibi_tts_capi/src/sonic.rs`)
- Note on NVDA compatibility: NVDA itself is licensed under GPLv2+. If redistributing compiled binaries together with NVDA, review Apache-2.0 / GPLv3 licensing obligations.
