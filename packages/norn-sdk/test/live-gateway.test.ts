import { test } from "bun:test"
import assert from "node:assert/strict"
import { Effect } from "effect"
import { connectLive, earlyLimitBytes, liveGateway, livePath, type LiveConnection, type LiveGrant } from "../../../apps/studio/scripts/live-gateway.ts"
import { Arbitrary, between, checkProperty, literals, oneOf } from "../../../tools/norn-ts/test/property.ts"

type Early = { readonly sizes: readonly number[]; readonly ending: number; readonly waitMs: number }
type Seen = { readonly frames: readonly number[]; readonly code: number }

const pass = (code: number) => code === 1000 || code === 1001 || code === 1009 || code >= 4000 ? code : 1011

async function follow({ sizes, ending, waitMs }: Early): Promise<Seen> {
  const said = Promise.withResolvers<void>()
  const cell = Bun.serve({
    port: 0,
    fetch: (request, server) => server.upgrade(request, { headers: { "sec-websocket-protocol": "norn.live.v2" } }) ? undefined : new Response(null, { status: 400 }),
    websocket: {
      open(socket) {
        for (const size of sizes) socket.send("m".repeat(size))
        if (ending > 0) socket.close(ending, "cell")
        said.resolve()
      },
      message() {},
    },
  })
  const grant: LiveGrant = {
    origin: cell.url.origin, search: "", tokenSeconds: 300,
    token: () => "t", current: () => true, confirmed: () => Promise.resolve(true), permits: () => Promise.resolve(true),
  }
  const host = Bun.serve<LiveConnection>({
    port: 0,
    websocket: liveGateway,
    async fetch(request, server) {
      const connection = await connectLive(grant, request.headers.get("sec-websocket-protocol"))
      if (!connection) return new Response(null, { status: 503 })
      await said.promise
      await Bun.sleep(waitMs)
      return server.upgrade(request, { headers: { "sec-websocket-protocol": "norn.live.v2" }, data: { ...grant, ...connection } }) ? undefined : new Response(null, { status: 400 })
    },
  })
  const frames: number[] = []
  const closed = Promise.withResolvers<number>()
  const page = new WebSocket(host.url.origin.replace("http:", "ws:") + livePath, ["norn.live.v2"])
  const total = sizes.reduce((sum, size) => sum + size, 0)
  const complete = () => {
    if (ending === 0 && total <= earlyLimitBytes && frames.length === sizes.length) page.close(1000)
  }
  page.onopen = complete
  page.onmessage = ({ data }) => { frames.push(String(data).length); complete() }
  page.onclose = ({ code }) => closed.resolve(code)
  const code = await closed.promise
  await Promise.all([host.stop(true), cell.stop(true)])
  return { frames, code }
}

test("a page gets all the cell said before it was ready and how it ended, or is closed at the limit", () =>
  Effect.runPromise(checkProperty(
    "early messages",
    Arbitrary.all({
      sizes: Arbitrary.array(oneOf(between(1, 2_000), literals([earlyLimitBytes - 1, earlyLimitBytes, earlyLimitBytes + 1])), { maxLength: 6 }),
      ending: literals([0, 1000, 1011, 1013, 4401]),
      waitMs: literals([20, 40]),
    }),
    early => Effect.promise(async () => {
      const { frames, code } = await follow(early)
      const total = early.sizes.reduce((sum, size) => sum + size, 0)
      if (total > earlyLimitBytes) assert.deepEqual({ frames, code }, { frames: [], code: 1009 })
      else assert.deepEqual({ frames, code }, { frames: early.sizes, code: pass(early.ending || 1000) })
    }),
    { runs: 40 },
  )))
