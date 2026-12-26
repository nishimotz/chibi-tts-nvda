"""Build the chibi-tts NVDA add-on package (.nvda-addon)."""

from __future__ import annotations

import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent
ADDON_DIR = ROOT / "addon"
DIST_DIR = ROOT / "dist"


def get_version(manifest: Path) -> str:
	for line in manifest.read_text(encoding="utf-8").splitlines():
		if line.startswith("version"):
			return line.split("=", 1)[1].strip()
	return "0.0.0"


def main() -> None:
	version = get_version(ADDON_DIR / "manifest.ini")
	DIST_DIR.mkdir(parents=True, exist_ok=True)
	out_path = DIST_DIR / f"chibiTts-{version}.nvda-addon"
	with zipfile.ZipFile(out_path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
		for path in sorted(ADDON_DIR.rglob("*")):
			if path.is_file() and "__pycache__" not in path.parts and path.suffix != ".pyc":
				zf.write(path, path.relative_to(ADDON_DIR).as_posix())
		for meta_name in ("LICENSE", "NOTICE"):
			meta_path = ROOT / meta_name
			if meta_path.is_file():
				zf.write(meta_path, meta_name)
	print(f"Created {out_path}")


if __name__ == "__main__":
	main()
