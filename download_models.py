"""Download and SHA-256-verify chibi-tts, chibi-yomi, and words.tsv from Hugging Face.

Reads pinned revisions, paths, sizes, and SHA-256 checksums directly from
vendor/chibi-runtime/js/catalog.mjs so there is a single source of truth.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent
CATALOG_PATH = ROOT / "vendor" / "chibi-runtime" / "js" / "catalog.mjs"
DEFAULT_OUT_DIR = ROOT / "addon" / "synthDrivers" / "chibiTtsLib" / "models"
HF_BASE = "https://huggingface.co"


def load_catalog() -> dict:
	text = CATALOG_PATH.read_text(encoding="utf-8")
	match = re.search(r"export\s+default\s+(\{.*\})\s*;?\s*$", text, re.S)
	if not match:
		raise RuntimeError(f"Could not parse catalog JSON from {CATALOG_PATH}")
	return json.loads(match.group(1))


def sha256_file(path: Path) -> str:
	h = hashlib.sha256()
	with path.open("rb") as f:
		for chunk in iter(lambda: f.read(65536), b""):
			h.update(chunk)
	return h.hexdigest().lower()


def download_and_verify(url: str, out_path: Path, expected_size: int, expected_sha256: str) -> None:
	if out_path.is_file():
		if out_path.stat().st_size == expected_size and sha256_file(out_path) == expected_sha256.lower():
			print(f"OK (cached): {out_path.name} ({expected_size:,d} bytes)")
			return
		print(f"Re-downloading {out_path.name} (existing file did not match expected size/hash)")

	print(f"Downloading {out_path.name} from {url} ...")
	tmp_path = out_path.with_suffix(out_path.suffix + ".part")
	urllib.request.urlretrieve(url, tmp_path)
	actual_size = tmp_path.stat().st_size
	actual_sha256 = sha256_file(tmp_path)
	if actual_size != expected_size:
		tmp_path.unlink(missing_ok=True)
		raise RuntimeError(f"Size mismatch for {out_path.name}: got {actual_size}, expected {expected_size}")
	if actual_sha256 != expected_sha256.lower():
		tmp_path.unlink(missing_ok=True)
		raise RuntimeError(
			f"SHA-256 mismatch for {out_path.name}: got {actual_sha256}, expected {expected_sha256}"
		)
	tmp_path.replace(out_path)
	print(f"OK: {out_path.name} ({actual_size:,d} bytes, sha256={actual_sha256})")


def main() -> None:
	parser = argparse.ArgumentParser(description=__doc__)
	parser.add_argument(
		"--variant",
		choices=("int4", "int8"),
		default="int4",
		help="Model quantization variant to download (default: int4)",
	)
	parser.add_argument(
		"--out-dir",
		type=Path,
		default=DEFAULT_OUT_DIR,
		help=f"Output directory (default: {DEFAULT_OUT_DIR})",
	)
	args = parser.parse_args()

	catalog = load_catalog()
	models = {entry["name"]: entry for entry in catalog["models"]}
	args.out_dir.mkdir(parents=True, exist_ok=True)

	targets = [
		("chibi-tts", args.variant),
		("chibi-yomi", args.variant),
		("chibi-yomi", "words"),
	]
	for model_name, file_type in targets:
		entry = models[model_name]
		file_entry = next(f for f in entry["files"] if f["type"] == file_type)
		rel_path = file_entry["file"]
		filename = Path(rel_path).name
		url = f"{HF_BASE}/{entry['repository']}/resolve/{entry['revision']}/{rel_path}"
		download_and_verify(url, args.out_dir / filename, file_entry["size"], file_entry["sha256"])


if __name__ == "__main__":
	main()
