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
image = Image.new("RGB", (1200, 500), "white")
draw = ImageDraw.Draw(image)
font = ImageFont.load_default(size=76)
draw.text((72, 120), "Sent Ahmed 5000", fill="black", font=font)
draw.text((72, 250), "East site expenses receipt", fill="black", font=font)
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

export async function mediaSample(
  kind: "image" | "pdf" | "audio" | "video",
): Promise<{ source: Observation; uri?: string }> {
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
    const result = JSON.parse(await decode(args, env)) as Pick<Observation, "digest" | "extractor" | "segments">
    const source: Observation = {
      ...message(""),
      source: "media",
      record: kind,
      ...result,
    }
    const uri =
      kind === "pdf"
        ? undefined
        : `data:${mediaTypes[kind][1]};base64,${(await readFile(path)).toString("base64")}`
    return { source, ...(uri ? { uri } : {}) }
  } finally {
    await rm(root, { recursive: true, force: true })
  }
}
