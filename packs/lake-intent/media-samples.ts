import { generated } from "./gateway-demo.ts"
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { message } from "./inbox.ts"
import type { Observation } from "./adapter/resolve.ts"

const scratch = tmpdir()
const mediaTypes = {
  image: ["png", "image/png"],
  pdf: ["pdf", "application/pdf"],
  audio: ["wav", "audio/wav"],
  video: ["mp4", "video/mp4"],
} as const

const generate = String.raw`
import sys
from pathlib import Path
from PIL import Image, ImageDraw, ImageFont

kind = sys.argv[1]
root = Path(sys.argv[2])
image = Image.new("RGB", (1200, 850), "white")
draw = ImageDraw.Draw(image)
def label(x, y, text, size, color="#171c2b"):
    draw.text((x, y), text, fill=color, font=ImageFont.load_default(size=size))

if kind == "pdf":
    draw.rounded_rectangle((64, 55, 144, 135), radius=20, fill="#493dda")
    label(85, 67, "N", 52, "white")
    label(164, 70, "Northstar Works", 47)
    label(880, 78, "Sample  /  018", 34, "#596079")
    label(64, 206, "Expense receipt", 68)
    label(64, 310, "17 December 2026", 39, "#596079")
    draw.line((64, 405, 1136, 405), fill="#cdd3e0", width=3)
    for i, (key, value) in enumerate([("Recipient", "Ahmed"), ("Amount", "5000"), ("Location", "East")]):
        label(68, 450+i*118, key, 44, "#596079")
        label(705, 443+i*118, value, 53)
        draw.line((64, 540+i*118, 1136, 540+i*118), fill="#e1e4ee", width=2)
else:
    draw.rounded_rectangle((56, 55, 1144, 795), radius=46, fill="#ecf8f6")
    label(122, 114, "Payment sent", 72, "#066f63")
    for i, (key, value) in enumerate([("To", "Ahmed"), ("Amount", "5000"), ("Site", "East")]):
        y = 309+i*154
        label(122, y, key, 53, "#3d5864")
        label(748, y, value, 60)
output = root / ("sample." + ("png" if kind == "image" else "pdf"))
image.save(output, format="PNG" if kind == "image" else "PDF", quality=96, creationDate=None, modDate=None)
print(output)
`

async function decode(args: string[], env: Record<string, string>) {
  const child = Bun.spawn(args, { env, stdout: "pipe", stderr: "ignore" })
  const [code, output] = await Promise.all([child.exited, new Response(child.stdout).text()])
  if (code !== 0) throw Error("Unable to read synthetic media")
  return output
}

export type Media = {
  bytes: Buffer
  contentType: string
  page?: Buffer
  words: { text: string; x: number; y: number; w: number; h: number }[]
}

export async function mediaSample(
  kind: "image" | "pdf" | "audio" | "video",
): Promise<{ source: Observation; uri?: string; media: Media }> {
  const root = await mkdtemp(join(scratch, "sample-"))
  try {
    const python = process.env.LAKE_PYTHON || "python"
    const env = { PATH: process.env.PATH ?? "", TMPDIR: root }
    let path = join(root, "sample." + mediaTypes[kind][0])
    if (kind === "video" || kind === "audio") {
      const sample = generated(kind)
      const uri = (kind === "audio" ? sample.media?.audio : sample.media?.videos)?.[0]
      if (!uri) throw Error("Missing synthetic sample")
      await writeFile(path, Buffer.from(uri.slice(uri.indexOf(",") + 1), "base64"))
    } else {
      path = (await decode([python, "-c", generate, kind, root], env)).trim()
    }
    const extractor = join(import.meta.dir, "adapter", "media.py")
    const args = [python, extractor, kind, path]
    if (kind !== "audio") {
      const tessdata = process.env.TESSDATA
      if (!tessdata) throw Error("Set TESSDATA to the directory containing eng.traineddata")
      args.push("--tessdata", tessdata)
    }
    const page = kind === "pdf" || kind === "image"
    if (page) args.push("--preview", root)
    const result = JSON.parse(await decode(args, env)) as Pick<Observation, "digest" | "extractor" | "segments">
    const source: Observation = {
      ...message(""),
      source: "media",
      record: kind,
      ...result,
    }
    const bytes = await readFile(path)
    const media: Media = {
      bytes,
      contentType: mediaTypes[kind][1],
      words: page ? await Bun.file(join(root, "words.json")).json() : [],
      ...(page ? { page: await readFile(join(root, "page.png")) } : {}),
    }
    const uri = kind === "pdf" ? undefined : `data:${mediaTypes[kind][1]};base64,${bytes.toString("base64")}`
    return { source, media, ...(uri ? { uri } : {}) }
  } finally {
    await rm(root, { recursive: true, force: true })
  }
}
