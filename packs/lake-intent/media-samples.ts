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
    const path = join(root, "sample." + mediaTypes[kind][0])
    if (kind === "video" || kind === "audio") {
      const sample = generated(kind)
      const uri = (kind === "audio" ? sample.media?.audio : sample.media?.videos)?.[0]
      if (!uri) throw Error("Missing synthetic sample")
      await writeFile(path, Buffer.from(uri.slice(uri.indexOf(",") + 1), "base64"))
    } else {
      await decode([python, join(import.meta.dir, "adapter", "sample_receipt.py"), kind, path], env)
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
