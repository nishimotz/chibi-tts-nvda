use std::path::PathBuf;
use std::time::Instant;

use chibi_tts::model::{Model as TtsModel, Options};
use chibi_yomi::layer1::layer1;
use chibi_yomi::model::Model as YomiModel;
use chibi_yomi::words::Words;

fn main() {
    let model_dir = std::env::var_os("CHIBI_TTS_MODEL_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("addon")
                .join("synthDrivers")
                .join("chibiTtsLib")
                .join("models")
        });

    let tts_raw = std::fs::read(model_dir.join("chibi-tts-int4.gguf")).expect("read chibi-tts-int4.gguf");
    let yomi_raw = std::fs::read(model_dir.join("chibi-yomi-int4.gguf")).expect("read chibi-yomi-int4.gguf");
    let tts_g = chibi_core::gguf::read(chibi_core::memory::leak_aligned(&tts_raw)).expect("parse tts gguf");
    let yomi_g = chibi_core::gguf::read(chibi_core::memory::leak_aligned(&yomi_raw)).expect("parse yomi gguf");
    let tts = TtsModel::new(&tts_g).expect("load tts model");
    let yomi = YomiModel::new(&yomi_g).expect("load yomi model");
    let words = Words::parse(
        &std::fs::read_to_string(model_dir.join("words.tsv")).expect("read words.tsv"),
    )
    .expect("parse words.tsv");
    let sym_map: std::collections::HashMap<String, usize> = tts
        .config
        .symbols
        .iter()
        .enumerate()
        .map(|(i, s)| (s.clone(), i))
        .collect();
    let unk = *sym_map.get("<unk>").unwrap_or(&0);

    let cases = [
        ("short", "こんにちは。"),
        ("ui_menu", "ファイルメニュー、サブメニュー、AltプラスF。"),
        ("mixed_en", "GitHubのPull Requestをマージしました。"),
        ("sent3", "NVDAの音声エンジンとして実用になる速度か計測しています。"),
    ];

    // Warmup
    {
        let (prep, spans) = words.find("テスト。", &Words::default());
        let yo = yomi.read(&prep, &spans).unwrap();
        let l1 = layer1(&prep, &yo.tokens, &yo.long).unwrap();
        let ids: Vec<usize> = l1.symbols.iter().map(|s| sym_map.get(s).copied().unwrap_or(unk)).collect();
        let stress: Vec<usize> = l1.pitch.iter().map(|&p| p as usize).collect();
        let opts = Options { voice: 0, speed: 1.0, pitch_shift: 0.0, pitch_range: 1.0, seed: 0 };
        let _ = tts.synthesize::<String>(&ids, &stress, &opts, None, None, Ok).unwrap();
    }

    for (label, text) in cases {
        let mut best_y = f64::INFINITY;
        let mut best_t = f64::INFINITY;
        let mut dur_ms = 0.0;
        let mut frames = 0;
        for _ in 0..3 {
            let t0 = Instant::now();
            let (prep, spans) = words.find(text, &Words::default());
            let yo = yomi.read(&prep, &spans).unwrap();
            let l1 = layer1(&prep, &yo.tokens, &yo.long).unwrap();
            let yomi_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let ids: Vec<usize> = l1.symbols.iter().map(|s| sym_map.get(s).copied().unwrap_or(unk)).collect();
            let stress: Vec<usize> = l1.pitch.iter().map(|&p| p as usize).collect();
            let opts = Options { voice: 0, speed: 1.0, pitch_shift: 0.0, pitch_range: 1.0, seed: 0 };
            let t1 = Instant::now();
            let out = tts.synthesize::<String>(&ids, &stress, &opts, None, None, Ok).unwrap();
            let tts_ms = t1.elapsed().as_secs_f64() * 1000.0;
            best_y = best_y.min(yomi_ms);
            best_t = best_t.min(tts_ms);
            dur_ms = (out.audio.len() as f64 / tts.config.sample_rate as f64) * 1000.0;
            frames = out.audio.len() / tts.config.hop;
        }
        println!(
            "{label:8}: yomi={best_y:6.1} ms | tts={best_t:6.1} ms | total={:6.1} ms | audio={dur_ms:6.1} ms | {:5.1}x RT | frames={frames}",
            best_y + best_t,
            dur_ms / (best_y + best_t)
        );
    }
}
