//! C ABI wrapper around chibi-runtime (chibi-tts + chibi-yomi) for NVDA.
//!
//! Includes line-for-line ports of `js/frontend.js` (`devoice-v2`, `modelInput`,
//! `finished`, `sentences`, `shorter`) and `js/tts.mjs` (`limitPeak`).

use std::alloc::{Layout, alloc, dealloc};
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString};
use std::fs;
use std::os::raw::{c_char, c_int};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;

mod sonic;

use chibi_tts::model::{Model as TtsModel, Options as TtsOptions};
use chibi_yomi::layer1::layer1;
use chibi_yomi::model::Model as YomiModel;
use chibi_yomi::words::Words;

const PAD: &str = "<pad>";
const BOS: &str = "<bos>";
const EOS: &str = "<eos>";
const SP: &str = "<sp>";
const UNK: &str = "<unk>";
const FALL: u8 = 3;
const HIGH: u8 = 2;
const PEAK: f32 = 0.99;

const ENDS: &str = "。．！？!?…";
const OPENING: &str = "「『（(【〈《“‘";
const CLOSING: &str = "」』）)】〉》\"'”’";

fn is_punct(s: &str) -> bool {
    matches!(s, "_" | "?" | "!")
}

fn is_mora_end(s: &str) -> bool {
    matches!(
        s,
        "a" | "i" | "u" | "e" | "o" | "A" | "I" | "U" | "E" | "O" | "N" | "cl"
    )
}

fn is_voiceless_onset(s: &str) -> bool {
    matches!(
        s,
        "k" | "s"
            | "t"
            | "h"
            | "p"
            | "f"
            | "sh"
            | "ch"
            | "ts"
            | "ky"
            | "hy"
            | "py"
            | "fy"
            | "ty"
            | "kw"
    )
}

fn is_fricative(s: &str) -> bool {
    matches!(s, "s" | "sh" | "h" | "f" | "hy" | "fy")
}

fn is_final_boundary(s: &str) -> bool {
    matches!(s, "_" | "?" | "!" | EOS)
}

fn has_alnum(s: &str) -> bool {
    s.chars().any(|c| c.is_alphanumeric())
}

fn is_decimal_point(chars: &[char], i: usize) -> bool {
    chars[i] == '．'
        && i > 0
        && i + 1 < chars.len()
        && chars[i - 1].is_numeric()
        && chars[i + 1].is_numeric()
}

/// Port of `js/frontend.js`'s `finished(text)`.
fn finished(text: &str) -> String {
    let body = text.trim_end_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if body.is_empty() {
        return text.to_string();
    }
    let chars: Vec<char> = body.chars().collect();
    let mut end = chars.len();
    while end > 0 && CLOSING.contains(chars[end - 1]) {
        end -= 1;
    }
    if end > 0 {
        let last = chars[end - 1];
        if ENDS.contains(last) || "、，,".contains(last) {
            return text.to_string();
        }
    }
    format!("{body}。")
}

/// Port of `js/frontend.js`'s `sentences(text)`.
fn split_sentences(text: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    for line in text.split(['\r', '\n']) {
        let mut collapsed = String::with_capacity(line.len());
        let mut in_space = false;
        for c in line.chars() {
            if c.is_whitespace() || c == '\u{feff}' {
                if !in_space {
                    collapsed.push(' ');
                    in_space = true;
                }
            } else {
                collapsed.push(c);
                in_space = false;
            }
        }
        let chars: Vec<char> = collapsed.trim().chars().collect();
        let mut current = String::new();
        let mut depth: usize = 0;
        let mut ended = false;
        for (i, &ch) in chars.iter().enumerate() {
            if ended && (CLOSING.contains(ch) || ENDS.contains(ch)) {
                if let Some(last) = parts.last_mut() {
                    last.push(ch);
                }
                continue;
            }
            ended = false;
            current.push(ch);
            if OPENING.contains(ch) {
                depth += 1;
            } else if CLOSING.contains(ch) && depth > 0 {
                depth -= 1;
            } else if ENDS.contains(ch) && depth == 0 && !is_decimal_point(&chars, i) {
                parts.push(std::mem::take(&mut current));
                ended = true;
            }
        }
        if !current.trim().is_empty() {
            parts.push(current);
        }
    }
    let mut merged: Vec<String> = Vec::new();
    for part in parts {
        if !merged.is_empty() && !has_alnum(&part) {
            merged.last_mut().unwrap().push_str(&part);
        } else {
            merged.push(part);
        }
    }
    merged
        .into_iter()
        .filter(|p| has_alnum(p))
        .map(|p| p.trim().to_string())
        .collect()
}

/// Port of `js/frontend.js`'s `shorter(text)`.
fn shorter(text: &str) -> Vec<String> {
    let mut pieces: Vec<String> = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        current.push(ch);
        if "、，,；;：:".contains(ch) {
            pieces.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        pieces.push(current);
    }
    if pieces.len() > 1 {
        return pieces;
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() < 2 {
        return Vec::new();
    }
    let half = chars.len().div_ceil(2);
    vec![
        chars[..half].iter().collect(),
        chars[half..].iter().collect(),
    ]
}

struct Mora<'a> {
    onset: Vec<&'a str>,
    end: usize,
    pitch: u8,
    after: &'a str,
}

/// Port of `js/frontend.js`'s rule `devoice-v2`.
fn devoice<'a>(symbols: &[&'a str], pitch: &[u8], phones: &HashSet<String>) -> Vec<String> {
    let mut morae: Vec<Mora<'a>> = Vec::new();
    let mut onset: Vec<&'a str> = Vec::new();
    for (i, &s) in symbols.iter().enumerate() {
        if s == SP || s == EOS || is_punct(s) {
            if let Some(last) = morae.last_mut() {
                if last.after.is_empty() || last.after == SP {
                    last.after = s;
                }
            }
            continue;
        }
        if is_mora_end(s) {
            morae.push(Mora {
                onset: std::mem::take(&mut onset),
                end: i,
                pitch: pitch[i],
                after: "",
            });
        } else if phones.contains(s) {
            onset.push(s);
        }
    }

    let mut out: Vec<String> = symbols.iter().map(|&s| s.to_string()).collect();
    let mut done = vec![false; morae.len()];

    let candidate = |m: &Mora<'a>| -> bool {
        let end_sym = out[m.end].as_str();
        (end_sym == "i" || end_sym == "u")
            && m.onset
                .last()
                .is_some_and(|&last_onset| is_voiceless_onset(last_onset))
    };

    let can_go = |k: usize| -> bool {
        let m = &morae[k];
        if is_final_boundary(m.after) || k + 1 == morae.len() {
            return m.onset.last().copied() == Some("s") && out[m.end] == "u";
        }
        let next = &morae[k + 1];
        m.pitch != FALL
            && symbols[next.end] != "cl"
            && next
                .onset
                .first()
                .is_some_and(|&first_onset| is_voiceless_onset(first_onset))
    };

    let mut k = 0;
    while k < morae.len() {
        if !candidate(&morae[k]) || (k > 0 && done[k - 1]) || !can_go(k) {
            k += 1;
            continue;
        }
        let next = if k + 1 < morae.len() {
            Some(&morae[k + 1])
        } else {
            None
        };
        if let Some(nx) = next {
            if !is_final_boundary(morae[k].after)
                && nx.onset.first().is_some_and(|&o| is_fricative(o))
                && candidate(nx)
                && can_go(k + 1)
            {
                done[k + 1] = true;
                k += 2;
                continue;
            }
        }
        done[k] = true;
        k += 1;
    }

    for (j, m) in morae.iter().enumerate() {
        if done[j] {
            out[m.end] = out[m.end].to_uppercase();
        }
    }
    out
}

/// Port of `js/tts.mjs`'s `limitPeak`.
fn limit_peak(audio: &mut [f32]) {
    let mut loudest = 0.0f32;
    for &v in audio.iter() {
        loudest = loudest.max(v.abs());
    }
    if loudest > PEAK {
        let scale = PEAK / loudest;
        for v in audio.iter_mut() {
            *v *= scale;
        }
    }
}

/// Trim leading and trailing silence below `-45 dB` while keeping short margins
/// (`10 ms` lead, `25 ms` trail) and applying a `3 ms` linear edge fade to prevent clicks.
fn trim_silence(audio: &[f32], sample_rate: u32) -> Vec<f32> {
    const THRESHOLD: f32 = 0.005623413; // 10^(-45/20)
    let Some(first) = audio.iter().position(|v| v.abs() > THRESHOLD) else {
        return Vec::new();
    };
    let last = audio.iter().rposition(|v| v.abs() > THRESHOLD).unwrap();
    let lead_pad = (sample_rate as usize * 10) / 1000;
    let trail_pad = (sample_rate as usize * 25) / 1000;
    let fade_len = ((sample_rate as usize * 3) / 1000).max(1);

    let start = first.saturating_sub(lead_pad);
    let end = (last + 1 + trail_pad).min(audio.len());
    let mut out = audio[start..end].to_vec();
    let n = out.len();
    let fade_in = fade_len.min(n);
    for (i, v) in out[..fade_in].iter_mut().enumerate() {
        *v *= i as f32 / fade_in as f32;
    }
    let fade_out = fade_len.min(n);
    for i in 0..fade_out {
        out[n - 1 - i] *= i as f32 / fade_out as f32;
    }
    out
}

struct PreparedUtterance {
    ids: Vec<usize>,
    stress: Vec<usize>,
    symbols: Vec<String>,
    tokens: String,
}

/// Heap allocation aligned to 16 bytes that is freed when dropped.
/// Held inside `ChibiTtsHandle` *after* `tts` and `yomi` so the models are always
/// dropped before their backing GGUF bytes.
struct OwnedAlignedBytes {
    ptr: *mut u8,
    layout: Layout,
    len: usize,
}

impl OwnedAlignedBytes {
    fn from_slice(src: &[u8]) -> Result<Self, String> {
        let len = src.len();
        let layout = Layout::from_size_align(len.max(1), 16).map_err(|e| e.to_string())?;
        let ptr = unsafe { alloc(layout) };
        if ptr.is_null() {
            return Err("out of memory".into());
        }
        if len > 0 {
            unsafe { ptr::copy_nonoverlapping(src.as_ptr(), ptr, len) };
        }
        Ok(Self { ptr, layout, len })
    }

    /// Borrow as `'static` slice for `chibi_core::gguf::read`.
    /// Safety: caller must ensure the owning `OwnedAlignedBytes` outlives all models
    /// borrowing from it (guaranteed by struct field drop order in `ChibiTtsHandle`).
    unsafe fn as_static_slice(&self) -> &'static [u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

impl Drop for OwnedAlignedBytes {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { dealloc(self.ptr, self.layout) };
        }
    }
}

pub struct ChibiTtsHandle {
    // Field drop order matters: `tts` and `yomi` borrow from `_tts_bytes` / `_yomi_bytes`,
    // so they MUST be declared before the backing buffers.
    tts: TtsModel<'static>,
    yomi: YomiModel<'static>,
    _tts_bytes: OwnedAlignedBytes,
    _yomi_bytes: OwnedAlignedBytes,
    words: Words,
    symbol_ids: HashMap<String, usize>,
    phones: HashSet<String>,
    unk_id: usize,
    /// Fixed per-voice log(F0 / pitch_reference) anchor calibrated once on load so
    /// lowering inflection flattens all utterances toward the same voice-specific pitch.
    voice_anchors: Vec<f32>,
}

const ANCHOR_CALIBRATION_TEXT: &str = "今日はいい天気ですね。明日の会議は三時からです。";

impl ChibiTtsHandle {
    fn from_layer1(
        &self,
        layer_syms: &[String],
        layer_pitch: &[u8],
        tokens: String,
    ) -> Option<PreparedUtterance> {
        let named: Vec<&str> = layer_syms
            .iter()
            .map(|s| {
                if self.symbol_ids.contains_key(s) {
                    s.as_str()
                } else {
                    UNK
                }
            })
            .collect();
        if !named.iter().any(|&s| self.phones.contains(s) || s == UNK) {
            return None;
        }
        let devoiced = devoice(&named, layer_pitch, &self.phones);
        let pitch_values = self.tts.config.pitch_values;
        let stress: Vec<usize> = if pitch_values == 4 {
            layer_pitch.iter().map(|&p| p as usize).collect()
        } else {
            layer_pitch
                .iter()
                .map(|&p| if p == FALL { HIGH as usize } else { p as usize })
                .collect()
        };
        let ids: Vec<usize> = devoiced
            .iter()
            .map(|s| self.symbol_ids.get(s).copied().unwrap_or(self.unk_id))
            .collect();
        Some(PreparedUtterance {
            ids,
            stress,
            symbols: devoiced,
            tokens,
        })
    }

    fn sentence_utterances(&self, sentence: &str) -> Result<Vec<PreparedUtterance>, String> {
        let trimmed = sentence.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let empty = Words::default();
        let (prepared, spans) = self.words.find(trimmed, &empty);
        let yomi_out = match self.yomi.read(&prepared, &spans) {
            Ok(out) => out,
            Err(e) => return self.split_pieces(trimmed, &e),
        };
        let l1 = match layer1(&prepared, &yomi_out.tokens, &yomi_out.long) {
            Ok(l) => l,
            Err(_) => return Ok(Vec::new()),
        };
        let Some(utt) = self.from_layer1(&l1.symbols, &l1.pitch, yomi_out.tokens) else {
            return Ok(Vec::new());
        };
        if utt.ids.len() <= self.tts.config.max_tokens.saturating_sub(12) {
            return Ok(vec![utt]);
        }
        self.split_pieces(trimmed, "too many tokens")
    }

    fn split_pieces(&self, sentence: &str, err: &str) -> Result<Vec<PreparedUtterance>, String> {
        let parts = shorter(sentence);
        if parts.is_empty() {
            return Err(format!("too long to speak, and too short to split: {sentence} ({err})"));
        }
        let mut out = Vec::new();
        for part in parts {
            out.extend(self.sentence_utterances(&part)?);
        }
        Ok(out)
    }

    fn text_utterances(&self, text: &str) -> Result<Vec<PreparedUtterance>, String> {
        let fin = finished(text);
        let mut out = Vec::new();
        for sentence in split_sentences(&fin) {
            out.extend(self.sentence_utterances(&sentence)?);
        }
        Ok(out)
    }

    fn calibrate_voice_anchors(&self) -> Vec<f32> {
        let n_voices = self.tts.voices();
        let Ok(utts) = self.text_utterances(ANCHOR_CALIBRATION_TEXT) else {
            return vec![0.0; n_voices];
        };
        if utts.is_empty() {
            return vec![0.0; n_voices];
        }
        (0..n_voices)
            .map(|voice| {
                let opts = TtsOptions {
                    voice,
                    speed: 1.0,
                    pitch_shift: 0.0,
                    pitch_range: 1.0,
                    seed: 0,
                };
                let mut sum = 0.0f64;
                let mut count = 0usize;
                for utt in &utts {
                    if let Ok((_, stages)) =
                        self.tts.stages(&utt.ids, &utt.stress, &opts, None, None, None)
                    {
                        let frames = stages.prosody.len() / 3;
                        for t in 0..frames {
                            if stages.prosody[3 * t + 1] > 0.0 {
                                sum += stages.prosody[3 * t] as f64;
                                count += 1;
                            }
                        }
                    }
                }
                if count > 0 {
                    (sum / count as f64) as f32
                } else {
                    0.0
                }
            })
            .collect()
    }
}

unsafe fn read_c_str<'a>(ptr: *const c_char, name: &str) -> Result<&'a str, String> {
    if ptr.is_null() {
        return Err(format!("{name} is null"));
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_str()
        .map_err(|e| format!("{name} is not valid UTF-8: {e}"))
}

unsafe fn write_err(msg: &str, out_err: *mut c_char, out_err_len: usize) {
    if out_err.is_null() || out_err_len == 0 {
        return;
    }
    let bytes = msg.as_bytes();
    let n = bytes.len().min(out_err_len - 1);
    unsafe {
        ptr::copy_nonoverlapping(bytes.as_ptr(), out_err as *mut u8, n);
        *out_err.add(n) = 0;
    }
}

fn load_gguf(path: &str) -> Result<(OwnedAlignedBytes, chibi_core::gguf::Gguf<'static>), String> {
    let raw = fs::read(path).map_err(|e| format!("failed to read {path}: {e}"))?;
    let buf = OwnedAlignedBytes::from_slice(&raw)?;
    let gguf = chibi_core::gguf::read(unsafe { buf.as_static_slice() })
        .map_err(|e| format!("failed to parse GGUF {path}: {e}"))?;
    Ok((buf, gguf))
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        format!("panic: {s}")
    } else if let Some(s) = payload.downcast_ref::<String>() {
        format!("panic: {s}")
    } else {
        "panic: unknown error".into()
    }
}

/// Create a synthesizer handle loading the chibi-tts and chibi-yomi GGUF models
/// and an optional chibi-yomi words.tsv dictionary path (may be null or empty).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn chibi_tts_create(
    tts_gguf_path: *const c_char,
    yomi_gguf_path: *const c_char,
    words_tsv_path: *const c_char,
    out_err: *mut c_char,
    out_err_len: usize,
) -> *mut ChibiTtsHandle {
    let caught = catch_unwind(AssertUnwindSafe(|| -> Result<ChibiTtsHandle, String> {
        let tts_path = unsafe { read_c_str(tts_gguf_path, "tts_gguf_path") }?;
        let yomi_path = unsafe { read_c_str(yomi_gguf_path, "yomi_gguf_path") }?;

        let (tts_bytes, tts_gguf) = load_gguf(tts_path)?;
        let (yomi_bytes, yomi_gguf) = load_gguf(yomi_path)?;

        let tts = TtsModel::new(&tts_gguf)?;
        let yomi = YomiModel::new(&yomi_gguf)?;

        let mut words = Words::default();
        if !words_tsv_path.is_null() {
            let wp = unsafe { read_c_str(words_tsv_path, "words_tsv_path") }?;
            if !wp.is_empty() {
                let tsv = fs::read_to_string(wp)
                    .map_err(|e| format!("failed to read {wp}: {e}"))?;
                words = Words::parse(&tsv)?;
            }
        }

        let mut symbol_ids = HashMap::with_capacity(tts.config.symbols.len());
        let mut phones = HashSet::new();
        for (idx, sym) in tts.config.symbols.iter().enumerate() {
            symbol_ids.insert(sym.clone(), idx);
            if sym != PAD && sym != BOS && sym != EOS && sym != SP && sym != UNK && !is_punct(sym) {
                phones.insert(sym.clone());
            }
        }
        let unk_id = symbol_ids.get(UNK).copied().unwrap_or(0);

        let mut handle = ChibiTtsHandle {
            tts,
            yomi,
            _tts_bytes: tts_bytes,
            _yomi_bytes: yomi_bytes,
            words,
            symbol_ids,
            phones,
            unk_id,
            voice_anchors: Vec::new(),
        };
        handle.voice_anchors = handle.calibrate_voice_anchors();

        Ok(handle)
    }));

    let result = match caught {
        Ok(res) => res,
        Err(payload) => Err(panic_message(payload)),
    };

    match result {
        Ok(handle) => Box::into_raw(Box::new(handle)),
        Err(msg) => {
            unsafe { write_err(&msg, out_err, out_err_len) };
            ptr::null_mut()
        }
    }
}

/// Destroy a handle created by `chibi_tts_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn chibi_tts_destroy(handle: *mut ChibiTtsHandle) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !handle.is_null() {
            unsafe { drop(Box::from_raw(handle)) };
        }
    }));
}

/// Return the output sample rate in Hz (typically 24000).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn chibi_tts_sample_rate(handle: *const ChibiTtsHandle) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if handle.is_null() {
            return 0;
        }
        unsafe { (*handle).tts.config.sample_rate as u32 }
    }))
    .unwrap_or(0)
}

/// Return the number of voices bundled in the chibi-tts model.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn chibi_tts_voice_count(handle: *const ChibiTtsHandle) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if handle.is_null() {
            return 0;
        }
        unsafe { (*handle).tts.voices() as u32 }
    }))
    .unwrap_or(0)
}

/// Return the calibrated fixed pitch anchor in Hz for `index`, or 0.0 on invalid handle/index.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn chibi_tts_voice_anchor_hz(
    handle: *const ChibiTtsHandle,
    index: u32,
) -> f32 {
    catch_unwind(AssertUnwindSafe(|| {
        if handle.is_null() {
            return 0.0;
        }
        let h = unsafe { &*handle };
        let Some(&anchor) = h.voice_anchors.get(index as usize) else {
            return 0.0;
        };
        h.tts.config.pitch_reference * anchor.exp()
    }))
    .unwrap_or(0.0)
}

/// Write the UTF-8 voice name for `index` into `out_buf` (null-terminated).
/// Returns the byte length (excluding null terminator), or 0 on invalid handle/index.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn chibi_tts_voice_name(
    handle: *const ChibiTtsHandle,
    index: u32,
    out_buf: *mut c_char,
    out_buf_len: usize,
) -> usize {
    catch_unwind(AssertUnwindSafe(|| {
        if handle.is_null() {
            return 0;
        }
        let h = unsafe { &*handle };
        let Some(name) = h.tts.config.voices.get(index as usize) else {
            return 0;
        };
        let bytes = name.as_bytes();
        if !out_buf.is_null() && out_buf_len > 0 {
            let n = bytes.len().min(out_buf_len - 1);
            unsafe {
                ptr::copy_nonoverlapping(bytes.as_ptr(), out_buf as *mut u8, n);
                *out_buf.add(n) = 0;
            }
        }
        bytes.len()
    }))
    .unwrap_or(0)
}

/// Add or replace a word reading in the loaded dictionary.
/// Both `word_utf8` and `reading_utf8` should already be NFKC-normalized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn chibi_tts_add_word(
    handle: *mut ChibiTtsHandle,
    word_utf8: *const c_char,
    reading_utf8: *const c_char,
    out_err: *mut c_char,
    out_err_len: usize,
) -> c_int {
    let caught = catch_unwind(AssertUnwindSafe(|| -> Result<(), String> {
        if handle.is_null() {
            return Err("handle is null".into());
        }
        let word = unsafe { read_c_str(word_utf8, "word_utf8") }?;
        let reading = unsafe { read_c_str(reading_utf8, "reading_utf8") }?;
        let h = unsafe { &mut *handle };
        h.words.add(word, reading)
    }));
    let result = match caught {
        Ok(res) => res,
        Err(payload) => Err(panic_message(payload)),
    };
    match result {
        Ok(()) => 0,
        Err(msg) => {
            unsafe { write_err(&msg, out_err, out_err_len) };
            -1
        }
    }
}

/// Synthesize NFKC-normalized Japanese text (automatically split into sentences,
/// devoiced with `devoice-v2`, time-stretched with Sonic to preserve phoneme durations
/// and pitch at high speeds, and peak-limited to 0.99) into signed 16-bit mono PCM.
/// Caller must free `*out_pcm` using `chibi_tts_free_i16(*out_pcm, *out_samples)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn chibi_tts_synthesize_i16(
    handle: *const ChibiTtsHandle,
    text_utf8: *const c_char,
    voice: u32,
    speed: f32,
    pitch_shift: f32,
    pitch_range: f32,
    seed: u32,
    out_pcm: *mut *mut i16,
    out_samples: *mut usize,
    out_err: *mut c_char,
    out_err_len: usize,
) -> c_int {
    if handle.is_null() || out_pcm.is_null() || out_samples.is_null() {
        unsafe { write_err("null pointer argument", out_err, out_err_len) };
        return -1;
    }
    unsafe {
        *out_pcm = ptr::null_mut();
        *out_samples = 0;
    }

    let caught = catch_unwind(AssertUnwindSafe(|| -> Result<Vec<i16>, String> {
        let text = unsafe { read_c_str(text_utf8, "text_utf8") }?;
        if text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let h = unsafe { &*handle };
        let utterances = h.text_utterances(text)?;
        if utterances.is_empty() {
            return Ok(Vec::new());
        }
        // Always synthesize at 1.0x inside chibi-tts so consonants never collapse to 1 frame;
        // apply pitch-preserving Sonic time-stretching afterward for any speed != 1.0.
        let opts = TtsOptions {
            voice: voice as usize,
            speed: 1.0,
            pitch_shift,
            pitch_range,
            seed,
        };
        let sample_rate = h.tts.config.sample_rate as u32;
        let clamped_speed = speed.clamp(0.25, 6.0);
        let pitch_anchor = h.voice_anchors.get(voice as usize).copied();
        let mut audio: Vec<f32> = Vec::new();
        for utt in utterances {
            let out = h.tts.synthesize_with_anchor::<String>(
                &utt.ids,
                &utt.stress,
                &opts,
                pitch_anchor,
                None,
                None,
                Ok,
            )?;
            let trimmed = trim_silence(&out.audio, sample_rate);
            if trimmed.is_empty() {
                continue;
            }
            if (clamped_speed - 1.0).abs() < 1e-3 {
                audio.extend_from_slice(&trimmed);
            } else {
                audio.extend_from_slice(&sonic::change_speed(&trimmed, sample_rate, clamped_speed));
            }
        }
        limit_peak(&mut audio);
        let pcm: Vec<i16> = audio
            .into_iter()
            .map(|s| (s.clamp(-1.0, 1.0) * 32767.0).round() as i16)
            .collect();
        Ok(pcm)
    }));

    let result = match caught {
        Ok(res) => res,
        Err(payload) => Err(panic_message(payload)),
    };

    match result {
        Ok(mut pcm) => {
            pcm.shrink_to_fit();
            let len = pcm.len();
            let ptr_pcm = if len == 0 {
                ptr::null_mut()
            } else {
                let p = pcm.as_mut_ptr();
                std::mem::forget(pcm);
                p
            };
            unsafe {
                *out_pcm = ptr_pcm;
                *out_samples = len;
            }
            0
        }
        Err(msg) => {
            unsafe { write_err(&msg, out_err, out_err_len) };
            -1
        }
    }
}

/// Return a UTF-8 diagnostic string showing chibi-yomi tokens and devoiced symbols
/// for NFKC-normalized `text_utf8`. Free with `chibi_tts_free_string`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn chibi_tts_debug_phonemes(
    handle: *const ChibiTtsHandle,
    text_utf8: *const c_char,
    out_err: *mut c_char,
    out_err_len: usize,
) -> *mut c_char {
    let caught = catch_unwind(AssertUnwindSafe(|| -> Result<CString, String> {
        if handle.is_null() {
            return Err("handle is null".into());
        }
        let text = unsafe { read_c_str(text_utf8, "text_utf8") }?;
        let h = unsafe { &*handle };
        let pitch_chars = ["", "L", "H", "F"];
        let mut lines = Vec::new();
        for utt in h.text_utterances(text)? {
            let syms: Vec<String> = utt
                .symbols
                .iter()
                .zip(&utt.stress)
                .map(|(s, &p)| format!("{s}{}", pitch_chars.get(p).copied().unwrap_or("")))
                .collect();
            lines.push(format!("tokens: {}\nphonemes: {}", utt.tokens, syms.join(" ")));
        }
        CString::new(lines.join("\n---\n")).map_err(|e| e.to_string())
    }));
    let result = match caught {
        Ok(res) => res,
        Err(payload) => Err(panic_message(payload)),
    };
    match result {
        Ok(s) => s.into_raw(),
        Err(msg) => {
            unsafe { write_err(&msg, out_err, out_err_len) };
            ptr::null_mut()
        }
    }
}

/// Free a string returned by `chibi_tts_debug_phonemes`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn chibi_tts_free_string(ptr_str: *mut c_char) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !ptr_str.is_null() {
            unsafe { drop(CString::from_raw(ptr_str)) };
        }
    }));
}

/// Free a PCM buffer returned by `chibi_tts_synthesize_i16`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn chibi_tts_free_i16(ptr_pcm: *mut i16, len: usize) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !ptr_pcm.is_null() && len > 0 {
            unsafe { drop(Vec::from_raw_parts(ptr_pcm, len, len)) };
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_silence_keeps_margins_and_handles_all_silent() {
        let sr = 24000;
        let all_zero = vec![0.0f32; 4800];
        assert!(trim_silence(&all_zero, sr).is_empty());

        let mut buf = vec![0.0f32; 24000]; // 1000 ms
        for s in &mut buf[4800..9600] {
            *s = 0.5; // 200 ms..400 ms active
        }
        let trimmed = trim_silence(&buf, sr);
        // Expected: (4800 - 240) .. (9600 + 600) => 4800 + 840 = 5640 samples (235 ms)
        assert_eq!(trimmed.len(), 5640);
        assert_eq!(trimmed[0], 0.0);
        assert_eq!(*trimmed.last().unwrap(), 0.0);
    }
}
