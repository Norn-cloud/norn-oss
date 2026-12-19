import assert from "node:assert/strict"
import { classify, type Inference } from "./adapter/decide.ts"
import { configuredGateway, gateway } from "./adapter/gateway.ts"
import { resolver, scopedReader, sha } from "./adapter/resolve.ts"
import { message, scope, transfers } from "./inbox.ts"
import { tasks } from "./draft.ts"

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
  assert.deepEqual(adapter.inspect(scope, kind), before)
  assert(!("graph" in result))
  if (kind === "transfer") assert.equal(before.reason, "ambiguous")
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
async function offline() {
  const route = { accountId: "a".repeat(32), gatewayId: "default", token: "example" }
  assert.throws(() => gateway({ ...route, accountId: "../" }))
  assert.throws(() => gateway({ ...route, gatewayId: "bad\nheader" }))
  const run = gateway(route)
  const original = globalThis.fetch
  let calls = 0
  try {
    globalThis.fetch = (async (url, init) => {
      calls++
      assert.equal(
        url,
        "https://api.cloudflare.com/client/v4/accounts/" +
          route.accountId +
          "/ai/run/@cf/cloudflare/clef-omni",
      )
      assert.equal(init?.redirect, "error")
      const headers = new Headers(init?.headers)
      assert.equal(headers.get("authorization"), "Bearer example")
      assert.equal(headers.get("cf-aig-gateway-id"), "default")
      assert.equal(headers.get("cf-aig-skip-cache"), "true")
      assert.equal(headers.get("cf-aig-collect-log"), "false")
      assert.equal(headers.get("cf-aig-collect-log-payload"), "false")
      assert(!String(init?.body).includes("east site"))
      const result = {
        model: "clef-omni",
        answers: Object.fromEntries(
          Object.entries(tasks).map(([name, t]) => [
            name,
            {
              choice: "other",
              confidence: 1,
              probabilities: { ...Object.fromEntries(Object.keys(t.choices).map((k) => [k, 0])), other: 1 },
            },
          ]),
        ),
      }
      if (calls === 2) return Response.json({ success: true, result })
      if (calls === 3) return new Response("sensitive body", { status: 429 })
      if (calls === 4)
        return Response.json(
          { success: true, result },
          { headers: { "cf-aig-request-id": "example", "cf-aig-cache-status": "HIT" } },
        )
      return Response.json({ success: true, result }, { headers: { "cf-aig-request-id": "example" } })
    }) as typeof fetch
    const transfer = cases[2]!
    assert.deepEqual((await sample(transfer, run)).abstained, {
      intent: "none_of_the_choices",
      priority: "none_of_the_choices",
      queue: "none_of_the_choices",
    })
    await assert.rejects(sample(transfer, run), /Missing fresh/)
    await assert.rejects(sample(transfer, run), /^Error: Gateway refused request \(HTTP 429\)$/)
    await assert.rejects(sample(transfer, run), /Missing fresh/)
    assert.equal(calls, 4)
  } finally {
    globalThis.fetch = original
  }
  console.log("Offline gateway checks passed with simulated responses.")
}

if (import.meta.main) {
  const args = Bun.argv.slice(2)
  if (!args.length) await offline()
  else if (args[0] === "--live" && args.length <= 2 && (!args[1] || args[1] === "--media")) {
    const run = configuredGateway()
    const samples: Sample[] = args[1] ? (["image", "audio", "video"] as const).map(generated) : cases
    for (const input of samples) console.log(JSON.stringify(await sample(input, run)))
  } else throw Error("Expected no arguments, --live or --live --media")
}
