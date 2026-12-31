#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
: "${TESSDATA:?Set TESSDATA to the directory containing eng.traineddata}"
export work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
python - <<'PY'
from PIL import Image, ImageFont, ImageDraw
from os import environ
image = Image.new("RGB", (960,540), "white")
ImageDraw.Draw(image).text((55,165), "Ahmed sent 5000", fill="black", font=ImageFont.load_default(size=72))
for ext in ("png","pdf"):
    image.save(environ["work"] + "/demo." + ext)
PY
ffmpeg -v error -f lavfi -i "flite=text='go forward ten meters':voice=slt" -ar 16000 "$work/demo.wav"
ffmpeg -v error -loop 1 -framerate 1 -i "$work/demo.png" -i "$work/demo.wav" -t 2 -c:v libx264 -threads 1 -pix_fmt yuv420p -movflags +faststart -c:a aac "$work/demo.mp4"
ffmpeg -v error -itsoffset 2.25 -i "$work/demo.mp4" -map 0:v -c copy -movflags +faststart "$work/delayed.mp4"
python ../../scripts/tools/media-extract/media.py video "$work/delayed.mp4" --tessdata "$TESSDATA" >"$work/delayed.json"
python - <<'CHECK'
import json, os, subprocess, sys
from pathlib import Path
work = Path(os.environ["work"])
frames = json.loads((work / "delayed.json").read_text())["segments"]
assert {s["sampleMs"] for s in frames} == {2250, 3250}, frames
for unit, count in (("x", 65536), ("😀", 32768)):
    path = work / "limit.txt"
    path.write_text(unit * count)
    command = [sys.executable, "../../scripts/tools/media-extract/media.py", "text", str(path)]
    subprocess.run(command, stdout=subprocess.DEVNULL, check=True)
    path.write_text(unit * count + "x")
    result = subprocess.run(command, capture_output=True)
    assert result.returncode and b"65536 UTF-16 units" in result.stderr
CHECK
for entry in image:png pdf:pdf audio:wav video:mp4; do
  kind="${entry%:*}"
  python ../../scripts/tools/media-extract/media.py "$kind" "$work/demo.${entry#*:}" --tessdata "$TESSDATA" --with-audio >"$work/media.json"
  bun inbox.ts --media "$work/media.json" >"$work/result.json"
  python - "$kind" <<'PY'
import os, json, sys
from pathlib import Path
work = Path(os.environ["work"])
kind = sys.argv[1]
segments = json.loads((work / "media.json").read_text())["segments"]
result = json.loads((work / "result.json").read_text())
print(kind, [segment["text"] for segment in segments], result["reason"])
if not any(s["kind"] == kind for s in segments):
    raise ValueError("Missing extraction")
if kind == "video" and not any(s["kind"] == "audio" for s in segments):
    raise ValueError("Missing soundtrack")
if result["reason"] != ("unresolved" if kind == "audio" else "ambiguous"):
    raise ValueError("Unexpected match")
PY
done
