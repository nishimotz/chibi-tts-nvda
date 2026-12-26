# A part of chibi-tts-nvda
# License: Apache-2.0

from __future__ import annotations

import ctypes
import os
import queue
import re
import threading
import time
import unicodedata
from collections import OrderedDict
from pathlib import Path
from typing import Any

import nvwave
from logHandler import log
from speech.commands import (
	BreakCommand,
	IndexCommand,
	PitchCommand,
	RateCommand,
	VolumeCommand,
)
from synthDriverHandler import (
	SynthDriver as BaseSynthDriver,
	VoiceInfo,
	synthDoneSpeaking,
	synthIndexReached,
)

_LIB_DIR = Path(__file__).resolve().parent / "chibiTtsLib"
_DLL_PATH = _LIB_DIR / "chibi_tts_capi.dll"
_MODEL_DIR = Path(os.environ.get("CHIBI_TTS_MODEL_DIR", str(_LIB_DIR / "models")))
_TTS_GGUF = _MODEL_DIR / "chibi-tts-int4.gguf"
_YOMI_GGUF = _MODEL_DIR / "chibi-yomi-int4.gguf"
_WORDS_TSV = _MODEL_DIR / "words.tsv"

_SENTENCE_SPLIT_RE = re.compile(r"(?<=[。！？\n])")
_CLAUSE_SPLIT_RE = re.compile(r"(?<=[、，,；;：:])")
_MAX_CHUNK_CHARS = 70
_ERR_BUF_SIZE = 512
_FEED_CHUNK_MS = 100


class _ChibiTtsEngine:
	"""Thin ctypes wrapper around chibi_tts_capi.dll."""

	def __init__(self, dllPath: Path, ttsGguf: Path, yomiGguf: Path, wordsTsv: Path | None) -> None:
		self._lib = ctypes.CDLL(str(dllPath))
		self._setupSignatures()
		errBuf = ctypes.create_string_buffer(_ERR_BUF_SIZE)
		wordsArg = str(wordsTsv).encode("utf-8") if wordsTsv and wordsTsv.is_file() else None
		handle = self._lib.chibi_tts_create(
			str(ttsGguf).encode("utf-8"),
			str(yomiGguf).encode("utf-8"),
			wordsArg,
			errBuf,
			_ERR_BUF_SIZE,
		)
		if not handle:
			raise RuntimeError(f"chibi_tts_create failed: {errBuf.value.decode('utf-8', errors='replace')}")
		self._handle: int | None = handle
		self.sampleRate: int = int(self._lib.chibi_tts_sample_rate(handle))
		self.voices: list[str] = self._loadVoices(handle)
		self.voiceAnchorsHz: list[float] = [
			float(self._lib.chibi_tts_voice_anchor_hz(handle, i))
			for i in range(len(self.voices))
		]

	def _setupSignatures(self) -> None:
		lib = self._lib
		lib.chibi_tts_create.argtypes = [
			ctypes.c_char_p,
			ctypes.c_char_p,
			ctypes.c_char_p,
			ctypes.c_char_p,
			ctypes.c_size_t,
		]
		lib.chibi_tts_create.restype = ctypes.c_void_p

		lib.chibi_tts_destroy.argtypes = [ctypes.c_void_p]
		lib.chibi_tts_destroy.restype = None

		lib.chibi_tts_sample_rate.argtypes = [ctypes.c_void_p]
		lib.chibi_tts_sample_rate.restype = ctypes.c_uint32

		lib.chibi_tts_voice_count.argtypes = [ctypes.c_void_p]
		lib.chibi_tts_voice_count.restype = ctypes.c_uint32

		lib.chibi_tts_voice_name.argtypes = [
			ctypes.c_void_p,
			ctypes.c_uint32,
			ctypes.c_char_p,
			ctypes.c_size_t,
		]
		lib.chibi_tts_voice_name.restype = ctypes.c_size_t

		lib.chibi_tts_voice_anchor_hz.argtypes = [ctypes.c_void_p, ctypes.c_uint32]
		lib.chibi_tts_voice_anchor_hz.restype = ctypes.c_float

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

	def _loadVoices(self, handle: int) -> list[str]:
		count = int(self._lib.chibi_tts_voice_count(handle))
		names: list[str] = []
		buf = ctypes.create_string_buffer(256)
		for i in range(count):
			length = int(self._lib.chibi_tts_voice_name(handle, i, buf, 256))
			if length > 0:
				names.append(buf.value.decode("utf-8", errors="replace"))
			else:
				names.append(str(i))
		return names

	def synthesizeI16(
		self,
		text: str,
		voice: int,
		speed: float,
		pitchShift: float,
		pitchRange: float,
		seed: int = 0,
	) -> bytes:
		if not self._handle:
			return b""
		normalized = unicodedata.normalize("NFKC", text).strip()
		if not normalized:
			return b""
		outPtr = ctypes.POINTER(ctypes.c_int16)()
		outLen = ctypes.c_size_t(0)
		errBuf = ctypes.create_string_buffer(_ERR_BUF_SIZE)
		rc = self._lib.chibi_tts_synthesize_i16(
			self._handle,
			normalized.encode("utf-8"),
			voice,
			speed,
			pitchShift,
			pitchRange,
			seed,
			ctypes.byref(outPtr),
			ctypes.byref(outLen),
			errBuf,
			_ERR_BUF_SIZE,
		)
		if rc != 0:
			raise RuntimeError(f"chibi_tts_synthesize_i16 failed: {errBuf.value.decode('utf-8', errors='replace')}")
		n = int(outLen.value)
		if n == 0 or not outPtr:
			return b""
		try:
			return ctypes.string_at(outPtr, n * ctypes.sizeof(ctypes.c_int16))
		finally:
			self._lib.chibi_tts_free_i16(outPtr, n)

	def close(self) -> None:
		if self._handle:
			self._lib.chibi_tts_destroy(self._handle)
			self._handle = None


def _rateToSpeed(rate: int) -> float:
	# 0 -> 0.5x, 50 -> 1.0x, 100 -> 3.0x
	clamped = max(0, min(100, rate))
	if clamped <= 50:
		return 0.5 + (clamped / 50.0) * 0.5
	return 1.0 + ((clamped - 50) / 50.0) * 2.0


def _pitchToShift(pitch: int) -> float:
	# 0 -> -0.35, 50 -> 0.0, 100 -> +0.35 (log-F0 offset)
	clamped = max(0, min(100, pitch))
	return ((clamped - 50) / 50.0) * 0.35


def _inflectionToRange(inflection: int) -> float:
	# 0 -> 0.0, 50 -> 1.0, 100 -> 2.0
	clamped = max(0, min(100, inflection))
	return clamped / 50.0


def _packPieces(pieces: list[str], maxChars: int) -> list[str]:
	packed: list[str] = []
	current = ""
	for piece in pieces:
		if not piece:
			continue
		if not current:
			current = piece
		elif len(current) + len(piece) <= maxChars:
			current += piece
		else:
			stripped = current.strip()
			if stripped:
				packed.append(stripped)
			current = piece
	if current.strip():
		packed.append(current.strip())
	return packed


def _splitLongChunk(text: str, maxChars: int = _MAX_CHUNK_CHARS) -> list[str]:
	text = text.strip()
	if not text:
		return []
	if len(text) <= maxChars:
		return [text]

	# First split at clause punctuation and pack back up to maxChars.
	clauses = _packPieces(_CLAUSE_SPLIT_RE.split(text), maxChars)
	out: list[str] = []
	for clause in clauses:
		if len(clause) <= maxChars:
			out.append(clause)
			continue
		# Next try whitespace boundaries (for long English/UI strings).
		wsParts = _packPieces(re.split(r"(\s+)", clause), maxChars)
		for part in wsParts:
			if len(part) <= maxChars:
				out.append(part)
			else:
				# Final fallback: hard character slices.
				for i in range(0, len(part), maxChars):
					sliceText = part[i : i + maxChars].strip()
					if sliceText:
						out.append(sliceText)
	return out


def _splitSentences(text: str) -> list[str]:
	out: list[str] = []
	for part in _SENTENCE_SPLIT_RE.split(text):
		out.extend(_splitLongChunk(part))
	return out


class SynthDriver(BaseSynthDriver):
	name = "chibiTts"
	description = "chibi-tts (local Japanese)"
	supportedSettings = (
		BaseSynthDriver.VoiceSetting(),
		BaseSynthDriver.RateSetting(),
		BaseSynthDriver.PitchSetting(),
		BaseSynthDriver.InflectionSetting(),
		BaseSynthDriver.VolumeSetting(),
	)
	supportedCommands = {
		IndexCommand,
		BreakCommand,
		PitchCommand,
		RateCommand,
		VolumeCommand,
	}
	supportedNotifications = {synthIndexReached, synthDoneSpeaking}

	@classmethod
	def check(cls) -> bool:
		return _DLL_PATH.is_file() and _TTS_GGUF.is_file() and _YOMI_GGUF.is_file()

	def __init__(self) -> None:
		self._engine = _ChibiTtsEngine(_DLL_PATH, _TTS_GGUF, _YOMI_GGUF, _WORDS_TSV)
		self._player = nvwave.WavePlayer(
			channels=1,
			samplesPerSec=self._engine.sampleRate,
			bitsPerSample=16,
		)
		self._voiceIndex = 0
		self._rate = 50
		self._pitch = 50
		self._inflection = 50
		self._volume = 100
		self._player.setVolume(all=self._volume / 100.0)

		self._queue: queue.Queue[tuple[int, list[Any]] | None] = queue.Queue()
		self._cancelGen = 0
		self._cancelLock = threading.Lock()
		self._busySince: float | None = None
		self._busyPhase = "idle"
		self._worker = threading.Thread(target=self._workerLoop, name="chibiTtsWorker", daemon=True)
		self._worker.start()
		log.info(
			"chibiTts initialized: sampleRate=%d, voices=%s, anchorsHz=%s",
			self._engine.sampleRate,
			self._engine.voices,
			[round(hz, 1) for hz in self._engine.voiceAnchorsHz],
		)

	def terminate(self) -> None:
		log.info("chibiTts terminating (lastPhase=%s)", self._busyPhase)
		self.cancel()
		self._queue.put(None)
		self._worker.join(timeout=2.0)
		if self._worker.is_alive():
			log.warning("chibiTtsWorker did not stop within 2s (phase=%s)", self._busyPhase)
		self._player.close()
		self._engine.close()

	def _get_availableVoices(self) -> OrderedDict[str, VoiceInfo]:
		voices: OrderedDict[str, VoiceInfo] = OrderedDict()
		for idx, name in enumerate(self._engine.voices):
			voices[str(idx)] = VoiceInfo(str(idx), name, "ja")
		return voices

	def _get_voice(self) -> str:
		return str(self._voiceIndex)

	def _set_voice(self, value: str) -> None:
		try:
			idx = int(value)
		except ValueError:
			return
		if 0 <= idx < len(self._engine.voices):
			self._voiceIndex = idx

	def _get_rate(self) -> int:
		return self._rate

	def _set_rate(self, value: int) -> None:
		self._rate = max(0, min(100, int(value)))

	def _get_pitch(self) -> int:
		return self._pitch

	def _set_pitch(self, value: int) -> None:
		self._pitch = max(0, min(100, int(value)))

	def _get_inflection(self) -> int:
		return self._inflection

	def _set_inflection(self, value: int) -> None:
		self._inflection = max(0, min(100, int(value)))

	def _get_volume(self) -> int:
		return self._volume

	def _set_volume(self, value: int) -> None:
		self._volume = max(0, min(100, int(value)))
		self._player.setVolume(all=self._volume / 100.0)

	def speak(self, speechSequence: list[Any]) -> None:
		if not self._worker.is_alive():
			log.error("chibiTtsWorker is not alive (lastPhase=%s); speech dropped", self._busyPhase)
			return
		busySince = self._busySince
		if busySince is not None:
			elapsed = time.monotonic() - busySince
			limit = 5.0 if self._busyPhase == "synthesize" else 15.0
			if elapsed > limit:
				log.warning(
					"chibiTtsWorker has been busy for %.1fs in phase=%s",
					elapsed,
					self._busyPhase,
				)
		with self._cancelLock:
			gen = self._cancelGen
		self._queue.put((gen, list(speechSequence)))

	def cancel(self) -> None:
		with self._cancelLock:
			self._cancelGen += 1
		try:
			while True:
				self._queue.get_nowait()
		except queue.Empty:
			pass
		log.debug("chibiTts cancel (gen=%d, phase=%s)", self._cancelGen, self._busyPhase)
		self._player.stop()

	def pause(self, switch: bool) -> None:
		self._player.pause(switch)

	def _isCancelled(self, gen: int) -> bool:
		with self._cancelLock:
			return gen != self._cancelGen

	def _feedChunked(self, gen: int, pcm: bytes, volume: int) -> None:
		chunkBytes = max(2, (self._engine.sampleRate * 2 * _FEED_CHUNK_MS) // 1000)
		chunkBytes -= chunkBytes % 2
		self._player.setVolume(all=volume / 100.0)
		for offset in range(0, len(pcm), chunkBytes):
			if self._isCancelled(gen):
				return
			chunk = pcm[offset : offset + chunkBytes]
			self._busyPhase = "feed"
			tFeed = time.monotonic()
			self._player.feed(chunk)
			feedMs = (time.monotonic() - tFeed) * 1000.0
			if feedMs > 2000.0:
				log.warning("chibiTts slow WavePlayer.feed: %.0f ms (chunk=%d B)", feedMs, len(chunk))

	def _workerLoop(self) -> None:
		while True:
			item = self._queue.get()
			if item is None:
				return
			gen, sequence = item
			if self._isCancelled(gen):
				continue

			rate = self._rate
			pitch = self._pitch
			inflection = self._inflection
			voice = self._voiceIndex
			volume = self._volume

			try:
				self._busySince = time.monotonic()
				self._busyPhase = "sequence"
				for cmd in sequence:
					if self._isCancelled(gen):
						break
					if isinstance(cmd, str):
						speed = _rateToSpeed(rate)
						shift = _pitchToShift(pitch)
						prange = _inflectionToRange(inflection)
						for sentence in _splitSentences(cmd):
							if self._isCancelled(gen):
								break
							self._busyPhase = "synthesize"
							t0 = time.monotonic()
							pcm = self._engine.synthesizeI16(
								sentence,
								voice=voice,
								speed=speed,
								pitchShift=shift,
								pitchRange=prange,
							)
							synthMs = (time.monotonic() - t0) * 1000.0
							if synthMs > 2000.0:
								log.warning(
									"chibiTts slow synth: %.0f ms (len=%d, voice=%d, speed=%.2f, pitch=%d, inflection=%d)",
									synthMs,
									len(sentence),
									voice,
									speed,
									pitch,
									inflection,
								)
							else:
								log.debug(
									"chibiTts synth: %.1f ms (len=%d, pcm=%d B, voice=%d, speed=%.2f, pitch=%d, inflection=%d)",
									synthMs,
									len(sentence),
									len(pcm),
									voice,
									speed,
									pitch,
									inflection,
								)
							if pcm and not self._isCancelled(gen):
								self._feedChunked(gen, pcm, volume)
					elif isinstance(cmd, IndexCommand):
						synthIndexReached.notify(synth=self, index=cmd.index)
					elif isinstance(cmd, BreakCommand):
						if cmd.time > 0:
							silenceSamples = int(self._engine.sampleRate * (cmd.time / 1000.0))
							if silenceSamples > 0:
								self._feedChunked(gen, b"\x00\x00" * silenceSamples, volume)
					elif isinstance(cmd, RateCommand):
						rate = cmd.newValue(rate)
					elif isinstance(cmd, PitchCommand):
						pitch = cmd.newValue(pitch)
					elif isinstance(cmd, VolumeCommand):
						volume = cmd.newValue(volume)

				if not self._isCancelled(gen):
					self._busyPhase = "idle-wait"
					tIdle = time.monotonic()
					self._player.idle()
					idleMs = (time.monotonic() - tIdle) * 1000.0
					if idleMs > 5000.0:
						log.warning("chibiTts slow WavePlayer.idle: %.0f ms", idleMs)
			except Exception:
				log.error("chibi-tts synthesis failed (phase=%s)", self._busyPhase, exc_info=True)
			finally:
				self._busySince = None
				self._busyPhase = "idle"
				if not self._isCancelled(gen):
					synthDoneSpeaking.notify(synth=self)
