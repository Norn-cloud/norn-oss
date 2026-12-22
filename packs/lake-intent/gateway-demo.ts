import { classify, type Inference } from "./adapter/decide.ts"
import { configuredGateway } from "./adapter/gateway.ts"
import { resolver, scopedReader, sha } from "./adapter/resolve.ts"
import { message, scope, tasks, transfers } from "./inbox.ts"

type Sample = {
  kind: string
  state: string
  media?: { images?: string[]; audio?: string[]; videos?: string[] }
  digest?: string
}

export function generated(kind: "image" | "audio" | "video"): Sample {
  const voice = "flite=text='I need to take time off next weekend.':voice=slt"
  const slide =
    "color=white:size=640x160:rate=2:duration=2,drawtext=text='All customers are locked out':fontsize=36:fontcolor=black:x=24:y=58"
  const encode = {
    image: ["-frames:v", "1", "-c:v", "png", "-f", "image2pipe"],
    audio: ["-ar", "16000", "-ac", "1", "-f", "wav"],
    video: ["-c:v", "libx264", "-pix_fmt", "yuv420p", "-movflags", "frag_keyframe+empty_moov", "-f", "mp4"],
  }
  const bytes = Bun.spawnSync(
    [
      "ffmpeg",
      "-v",
      "error",
      "-nostdin",
      "-f",
      "lavfi",
      "-i",
      kind === "audio" ? voice : slide,
      "-threads",
      "1",
      ...encode[kind],
      "pipe:1",
    ],
    { env: { PATH: process.env.PATH ?? "" } },
  )
  if (bytes.exitCode !== 0 || !bytes.stdout.length) throw Error("Unable to generate sample media")
  const mediaTypes = {
    audio: ["audio", "audio/wav"],
    video: ["videos", "video/mp4"],
    image: ["images", "image/png"],
  } as const satisfies Record<string, readonly [string, string]>
  const [field, mime] = mediaTypes[kind]
  return {
    kind,
    state: "Classify the attached message.",
    digest: sha(bytes.stdout),
    media: { [field]: ["data:" + mime + ";base64," + bytes.stdout.toString("base64")] },
  }
}

async function sample(input: Sample, run: Inference) {
  const { kind, state, media, digest } = input
  const source = {
    ...message(state),
    record: kind,
    ...(digest ? { source: kind, digest, extractor: "direct/1", segments: [] } : {}),
  }
  const adapter = resolver(scopedReader(scope, new Map([[kind, source]]), new Map([[kind, transfers]]), true))
  const before = adapter.inspect(scope, kind)
  const start = performance.now()
  const result = await classify(
    adapter,
    scope,
    kind,
    (principal, id, hash) => {
      if (principal.actor !== scope.actor || id !== before.id || hash !== source.digest) return
      return { revision: "clef-omni/demo-1", tasks, state, ...(media ? { media } : {}) }
    },
    run,
  )
  const choices = Object.fromEntries(
    Object.entries(result.decisions).map(([name, value]) => [name, value.choice]),
  )
  const abstained = Object.fromEntries(
    Object.entries(result.decisions).flatMap(([name, value]) =>
      value.abstention ? [[name, value.abstention]] : [],
    ),
  )
  return {
    kind,
    elapsedMs: Math.round(performance.now() - start),
    ...choices,
    abstained,
    entity: before.reason,
  }
}

const cases = [
  { kind: "outage", state: "All customers are locked out and cannot sign in." },
  { kind: "leave", state: "Can I take time off next weekend?" },
  { kind: "transfer", state: "I sent Ahmed 5k for site expenses." },
]
if (import.meta.main) {
  const args = Bun.argv.slice(2)
  if (args[0] === "--live" && args.length <= 2 && (!args[1] || args[1] === "--media")) {
    const run = configuredGateway()
    const samples: Sample[] = args[1] ? (["image", "audio", "video"] as const).map(generated) : cases
    for (const input of samples) console.log(JSON.stringify(await sample(input, run)))
  } else throw Error("Expected --live or --live --media")
}
