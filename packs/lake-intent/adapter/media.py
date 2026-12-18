import argparse
import hashlib
from importlib.metadata import version
import io
import json
import re
from pathlib import Path
import subprocess
import sys

MAX_BYTES = 16 * 1024 * 1024
MAX_PIXELS = 12000000
MAX_SECONDS = 30


def decode(args, blob, video=False):
    proc = subprocess.run(
        [
            "ffmpeg",
            "-nostdin",
            "-v",
            "info" if video else "error",
            *(["-copyts"] if video else []),
            "-threads",
            "1",
            "-protocol_whitelist",
            "pipe",
            "-i",
            "pipe:0",
            "-t",
            str(MAX_SECONDS),
            *args,
            "pipe:1",
        ],
        input=blob,
        capture_output=True,
        timeout=30,
        check=True,
    )
    if video:
        stamps = re.findall(rb"\[Parsed_showinfo_\d+ @ [^]]+\] n:\s*\d+ pts:\s*(-?\d+)", proc.stderr)
        return proc.stdout, [int(stamp) for stamp in stamps]
    return proc.stdout


def speech(blob, start=0):
    from pocketsphinx import Decoder

    data = decode(["-vn", "-f", "s16le", "-ac", "1", "-ar", "16000"], blob)
    decoder = Decoder()
    decoder.start_utt()
    decoder.process_raw(data, False, True)
    decoder.end_utt()
    if decoder.hyp() and decoder.hyp().hypstr.strip():
        yield dict(
            kind="audio",
            startMs=start,
            endMs=start + len(data) // 32,
            text=decoder.hyp().hypstr,
        )


def read_page(ocr, image, kind, page, time=None):
    from tesserocr import RIL

    width, height = image.size
    if width * height > MAX_PIXELS:
        raise ValueError("Image too large")
    ocr.SetImage(image.convert("RGB"))
    ocr.Recognize()
    it = ocr.GetIterator()
    while it:
        bounds = it.BoundingBox(RIL.TEXTLINE)
        if bounds:
            x, y, x1, y1 = bounds
            line = it.GetUTF8Text(RIL.TEXTLINE).strip()
            if line:
                if time is not None:
                    yield dict(kind=kind, sampleMs=time, text=line)
                else:
                    yield dict(
                        kind=kind,
                        page=page,
                        text=line,
                        box=[
                            x / width,
                            y / height,
                            (x1 - x) / width,
                            (y1 - y) / height,
                        ],
                    )
        if not it.Next(RIL.TEXTLINE):
            break


def measured_page(ocr, image, kind, page, preview):
    if not preview or page != 1:
        yield from read_page(ocr, image, kind, page)
        return
    image.save(preview / "page.png")
    from tesserocr import RIL

    segments = list(read_page(ocr, image, kind, page))
    words = []
    it = ocr.GetIterator()
    while it:
        bounds = it.BoundingBox(RIL.WORD)
        if bounds:
            x, y, right, bottom = bounds
            words.append(dict(
                text=it.GetUTF8Text(RIL.WORD).strip(),
                x=x / image.width, y=y / image.height,
                w=(right-x) / image.width, h=(bottom-y) / image.height,
            ))
        if not it.Next(RIL.WORD):
            break
    (preview / "words.json").write_text(json.dumps(words))
    yield from segments


def visual(ocr, kind, blob, preview):
    from PIL import Image

    if kind == "image":
        with Image.open(io.BytesIO(blob), formats=["PNG", "JPEG", "WEBP"]) as image:
            yield from measured_page(ocr, image, kind, 1, preview)
    elif kind == "pdf":
        import pypdfium2 as pdf

        with pdf.PdfDocument(blob) as doc:
            if len(doc) > 10:
                raise ValueError("Split PDF first")
            for n in range(len(doc)):
                page = doc[n]
                if page.get_width() * page.get_height() * 4 > MAX_PIXELS:
                    raise ValueError("PDF page too large")
                bitmap = page.render(scale=2)
                yield from measured_page(ocr, bitmap.to_pil(), kind, n + 1, preview)
                bitmap.close()
                page.close()
    else:
        frames, stamps = decode(
            [
                "-an",
                "-vf",
                "trim=duration=30,select='isnan(prev_selected_t)+gte(t-prev_selected_t,1)',"
                "scale=960:540:force_original_aspect_ratio=decrease,pad=960:540:(ow-iw)/2:(oh-ih)/2,"
                "settb=1/1000,showinfo,setpts=PTS-STARTPTS",
                "-fps_mode",
                "passthrough",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "-threads",
                "1",
            ],
            blob,
            video=True,
        )
        size = 960 * 540 * 3
        if not stamps or min(stamps) < 0 or len(stamps) * size != len(frames):
            raise ValueError("Missing or invalid frame timestamps")
        for index, stamp in enumerate(stamps):
            offset = index * size
            image = Image.frombytes("RGB", (960, 540), frames[offset : offset + size])
            yield from read_page(ocr, image, kind, 1, stamp)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("kind", choices=["text", "pdf", "image", "audio", "video"])
    parser.add_argument("file", type=Path)
    parser.add_argument("--tessdata", type=Path)
    parser.add_argument("--preview", type=Path)
    parser.add_argument("--with-audio", action="store_true")
    args = parser.parse_args()
    with args.file.open("rb") as f:
        blob = f.read(MAX_BYTES + 1)
    if not blob or len(blob) > MAX_BYTES:
        raise ValueError("Expected 1 byte to 16 MiB")
    segments = []
    versions = ["lake/2"]
    if args.kind == "text":
        segments.append(dict(kind="text", text=blob.decode("utf8")))
    elif args.kind != "audio":
        from tesserocr import PyTessBaseAPI, tesseract_version

        if not args.tessdata:
            parser.error("Provide --tessdata with eng.traineddata")
        model = (args.tessdata / "eng.traineddata").read_bytes()
        versions.extend(
            [tesseract_version().splitlines()[0], hashlib.sha256(model).hexdigest()]
        )
        if args.kind == "pdf":
            versions.append("pdfium/" + version("pypdfium2"))
        with PyTessBaseAPI(path=str(args.tessdata), lang="eng") as ocr:
            for segment in visual(ocr, args.kind, blob, args.preview):
                segments.append(segment)
                if len(segments) > 256:
                    raise ValueError("Split at 256 segments")
    if args.kind == "audio" or args.kind == "video" and args.with_audio:
        versions.append("pocketsphinx/" + version("pocketsphinx"))
        segments.extend(speech(blob))
    if args.kind in ("audio", "video"):
        versions.append("first-30s")
        versions.append(
            subprocess.check_output(["ffmpeg", "-version"], text=True).split()[2]
        )
    units = [len(s["text"].encode("utf-16-le")) // 2 for s in segments]
    if any(n > 65536 for n in units):
        raise ValueError("Split each segment at 65536 UTF-16 units")
    if len(segments) > 256 or sum(units) > 262144:
        raise ValueError("Split source first")
    json.dump(
        dict(
            digest=hashlib.sha256(blob).hexdigest(),
            extractor=" ".join(versions),
            segments=segments,
        ),
        sys.stdout,
    )


if __name__ == "__main__":
    main()
