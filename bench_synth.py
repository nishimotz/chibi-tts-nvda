"""Benchmark chibi_tts_capi.dll synthesis latency and write sample WAV files."""

from __future__ import annotations

import ctypes
import time
import unicodedata
import wave
from pathlib import Path

ROOT = Path(__file__).resolve().parent
LIB_DIR = ROOT / "addon" / "synthDrivers" / "chibiTtsLib"
DLL_PATH = LIB_DIR / "chibi_tts_capi.dll"
MODEL_DIR = LIB_DIR / "models"
OUT_DIR = ROOT / "dist" / "bench"

TTS_GGUF = MODEL_DIR / "chibi-tts-int4.gguf"
YOMI_GGUF = MODEL_DIR / "chibi-yomi-int4.gguf"
WORDS_TSV = MODEL_DIR / "words.tsv"

ERR_BUF = 512

SENTENCES = [
	("short", "こんにちは。"),
	("ui_menu", "ファイルメニュー、サブメニュー、AltプラスF。"),
	("long_ja", "おはようございます。今日はいい天気ですね。NVDAの音声エンジンとして実用になる速度か計測しています。"),
	("mixed_en", "GitHubのPull Requestをマージしました。"),
]


def main() -> None:
	lib = ctypes.CDLL(str(DLL_PATH))
	lib.chibi_tts_create.argtypes = [ctypes.c_char_p, ctypes.c_char_p, ctypes.c_char_p, ctypes.c_char_p, ctypes.c_size_t]
	lib.chibi_tts_create.restype = ctypes.c_void_p
	lib.chibi_tts_destroy.argtypes = [ctypes.c_void_p]
	lib.chibi_tts_destroy.restype = None
	lib.chibi_tts_sample_rate.argtypes = [ctypes.c_void_p]
	lib.chibi_tts_sample_rate.restype = ctypes.c_uint32
	lib.chibi_tts_voice_count.argtypes = [ctypes.c_void_p]
	lib.chibi_tts_voice_count.restype = ctypes.c_uint32
	lib.chibi_tts_voice_name.argtypes = [ctypes.c_void_p, ctypes.c_uint32, ctypes.c_char_p, ctypes.c_size_t]
	lib.chibi_tts_voice_name.restype = ctypes.c_size_t
	lib.chibi_tts_synthesize_i16.argtypes = [
		ctypes.c_void_p,
		ctypes.c_char_p,
		ctypes.c_uint32,
		ctypes.c_float,
		ctypes.c_float,
		ctypes.c_float,
		ctypes.c_uint32,
		ctypes.POINTER(ctypes.POINTER(ctypes.c_int16)),
		ctypes.POINTER(ctypes.c_size_t),
		ctypes.c_char_p,
		ctypes.c_size_t,
	]
	lib.chibi_tts_synthesize_i16.restype = ctypes.c_int
	lib.chibi_tts_free_i16.argtypes = [ctypes.POINTER(ctypes.c_int16), ctypes.c_size_t]
	lib.chibi_tts_free_i16.restype = None

	err = ctypes.create_string_buffer(ERR_BUF)
	t0 = time.perf_counter()
	handle = lib.chibi_tts_create(
		str(TTS_GGUF).encode("utf-8"),
		str(YOMI_GGUF).encode("utf-8"),
		str(WORDS_TSV).encode("utf-8"),
		err,
		ERR_BUF,
	)
	load_ms = (time.perf_counter() - t0) * 1000.0
	if not handle:
		raise RuntimeError(f"create failed: {err.value.decode('utf-8', errors='replace')}")

	try:
		sr = int(lib.chibi_tts_sample_rate(handle))
		vcount = int(lib.chibi_tts_voice_count(handle))
		names: list[str] = []
		vbuf = ctypes.create_string_buffer(256)
		for i in range(vcount):
			lib.chibi_tts_voice_name(handle, i, vbuf, 256)
			names.append(vbuf.value.decode("utf-8", errors="replace"))
		print(f"Loaded in {load_ms:.1f} ms | sample_rate={sr} Hz | voices={names}")

		OUT_DIR.mkdir(parents=True, exist_ok=True)
		for voice_idx, voice_name in enumerate(names):
			for speed in (1.0, 2.5):
				for label, text in SENTENCES:
					norm = unicodedata.normalize("NFKC", text)
					out_ptr = ctypes.POINTER(ctypes.c_int16)()
					out_len = ctypes.c_size_t(0)
					t1 = time.perf_counter()
					rc = lib.chibi_tts_synthesize_i16(
						handle,
						norm.encode("utf-8"),
						voice_idx,
						speed,
						0.0,
						1.0,
						0,
						ctypes.byref(out_ptr),
						ctypes.byref(out_len),
						err,
						ERR_BUF,
					)
					elapsed_ms = (time.perf_counter() - t1) * 1000.0
					if rc != 0:
						print(f"FAIL [{voice_name} x{speed} {label}]: {err.value.decode('utf-8', errors='replace')}")
						continue
					n = int(out_len.value)
					pcm = ctypes.string_at(out_ptr, n * 2) if n > 0 else b""
					lib.chibi_tts_free_i16(out_ptr, n)
					dur_ms = (n / sr) * 1000.0 if sr else 0.0
					xrt = (dur_ms / elapsed_ms) if elapsed_ms > 0 else 0.0
					print(
						f"  [{voice_name:6s} x{speed:.1f} {label:8s}] synth={elapsed_ms:6.1f} ms | audio={dur_ms:6.1f} ms | {xrt:5.1f}x RT"
					)
					if speed == 1.0 or label == "long_ja":
						wav_path = OUT_DIR / f"{voice_name}_x{speed:.1f}_{label}.wav"
						with wave.open(str(wav_path), "wb") as wf:
							wf.setnchannels(1)
							wf.setsampwidth(2)
							wf.setframerate(sr)
							wf.writeframes(pcm)
		print(f"WAV samples written to {OUT_DIR}")
	finally:
		lib.chibi_tts_destroy(handle)


if __name__ == "__main__":
	main()
