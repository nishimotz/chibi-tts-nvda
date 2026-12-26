use std::path::PathBuf;
use chibi_tts::model::{Model as TtsModel, Options};
use chibi_yomi::layer1::layer1;
use chibi_yomi::model::Model as YomiModel;
use chibi_yomi::words::Words;

fn main() {
    let model_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..").join("..").join("addon").join("synthDrivers").join("chibiTtsLib").join("models");
    let tts_raw = std::fs::read(model_dir.join("chibi-tts-int4.gguf")).unwrap();
    let yomi_raw = std::fs::read(model_dir.join("chibi-yomi-int4.gguf")).unwrap();
    let tts_g = chibi_core::gguf::read(chibi_core::memory::leak_aligned(&tts_raw)).unwrap();
    let yomi_g = chibi_core::gguf::read(chibi_core::memory::leak_aligned(&yomi_raw)).unwrap();
    let tts = TtsModel::new(&tts_g).unwrap();
    let yomi = YomiModel::new(&yomi_g).unwrap();
    let words = Words::parse(&std::fs::read_to_string(model_dir.join("words.tsv")).unwrap()).unwrap();
    let sym_map: std::collections::HashMap<String, usize> = tts.config.symbols.iter().enumerate().map(|(i, s)| (s.clone(), i)).collect();
    let unk = *sym_map.get("<unk>").unwrap_or(&0);

    let text = "NVDAの音声エンジンとして実用になる速度か計測しています。";
    let (prep, spans) = words.find(text, &Words::default());
    let yo = yomi.read(&prep, &spans).unwrap();
    let l1 = layer1(&prep, &yo.tokens, &yo.long).unwrap();
    let ids: Vec<usize> = l1.symbols.iter().map(|s| sym_map.get(s).copied().unwrap_or(unk)).collect();
    let stress: Vec<usize> = l1.pitch.iter().map(|&p| p as usize).collect();

    for speed in [1.0f32, 1.5, 2.0, 2.5, 3.0] {
        let opts = Options { voice: 0, speed, pitch_shift: 0.0, pitch_range: 1.0, seed: 0 };
        let out = tts.synthesize::<String>(&ids, &stress, &opts, None, None, Ok).unwrap();
        let phone_durs: Vec<(&str, usize)> = l1.symbols.iter().zip(&out.durations)
            .filter(|(s, _)| !matches!(s.as_str(), "<bos>" | "<eos>" | "<sp>" | "_"))
            .map(|(s, &d)| (s.as_str(), d)).collect();
        let n1 = phone_durs.iter().filter(|(_, d)| *d == 1).count();
        let n2 = phone_durs.iter().filter(|(_, d)| *d == 2).count();
        let total_f: usize = out.durations.iter().sum();
        let dur_ms = (out.audio.len() as f64 / tts.config.sample_rate as f64) * 1000.0;
        let peak = out.audio.iter().fold(0f32, |m, v| m.max(v.abs()));
        println!("speed={speed:.1} total_frames={total_f:3} audio={dur_ms:6.1}ms phones={} d==1:{n1:2} ({:.0}%) d==2:{n2:2} ({:.0}%) peak={peak:.3}",
            phone_durs.len(), n1 as f64 * 100.0 / phone_durs.len() as f64, n2 as f64 * 100.0 / phone_durs.len() as f64);
        if speed == 1.0 || speed == 2.0 || speed == 2.5 || speed == 3.0 {
            let line: Vec<String> = l1.symbols.iter().zip(&out.durations).map(|(s, d)| format!("{s}:{d}")).take(24).collect();
            println!("  {}", line.join(" "));
        }
    }
}
