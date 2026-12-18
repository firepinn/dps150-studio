#!/bin/sh
# Rebuilds the CJK fallback font from the characters the app shows: every
# non-ASCII character in the locales and the language names in main.rs.
# Run it after changing a translation.
set -e
here=$(cd "$(dirname "$0")/.." && pwd)
docker run --rm -v "$here":/w -w /w debian:bookworm bash -c '
apt-get update -qq >/dev/null && apt-get install -y -qq fonts-noto-cjk python3-fonttools >/dev/null 2>&1
python3 - <<PY
import pathlib
app = pathlib.Path("crates/dps150-studio")
text = (app / "locales/app.yml").read_text() + (app / "src/main.rs").read_text()
chars = sorted({c for c in text if ord(c) > 0x7F})
pathlib.Path("/tmp/chars.txt").write_text("".join(chars))
print(len(chars), "characters")
PY
python3 -c "from fontTools.ttLib import TTCollection; [print(i, f[\"name\"].getDebugName(4)) for i, f in enumerate(TTCollection(\"/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc\"))]"
python3 -m fontTools.subset /usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc --font-number=2 \
  --text-file=/tmp/chars.txt --layout-features="*" --no-hinting \
  --output-file=crates/dps150-studio/assets/fonts/NotoSansCJKsc-Regular.otf
chown '"$(id -u):$(id -g)"' crates/dps150-studio/assets/fonts/NotoSansCJKsc-Regular.otf'
