import { Database } from "bun:sqlite"
import { configuredGateway } from "./adapter/gateway.ts"
import { resolver, scopedReader } from "./adapter/resolve.ts"
import { retain } from "./adapter/review.ts"
import { inferenceDigest, schema, scopedInbox } from "./adapter/scoped.ts"
import { cell } from "./cell.ts"
import { generated } from "./gateway-demo.ts"
import { message, scope, tasks } from "./inbox.ts"

const args = Bun.argv.slice(2)
if (args[0] !== "--live" || args.length > 2 || (args[1] && args[1] !== "--media"))
  throw Error("Expected --live or --live --media")

const written = { ...message("I sent Ahmed 5k for site expenses"), state: "I sent Ahmed 5k for site expenses", uri: undefined }
const attached = (kind: "image" | "audio" | "video") => {
  const { state, media, digest } = generated(kind)
  const uri = Object.values(media ?? {}).flat()[0]
  if (!uri || !digest) throw Error("Unable to generate sample media")
  return { ...message(state), record: kind, source: kind, extractor: "direct/1", digest, segments: [], state, uri }
}

await cell(async (_request, transport, { baseUrl, bearer }) => {
  using db = new Database(":memory:")
  db.run("PRAGMA foreign_keys=ON")
  db.exec(schema)
  const inbox = scopedInbox(db, { principal: scope, baseUrl, bearer: bearer("reviewer") })
  const run = configuredGateway()
  const samples = args[1] ? (["image", "audio", "video"] as const).map(attached) : [written]
  for (const { state, uri, ...source } of samples) {
    const ref = source.record
    await retain(resolver(scopedReader(scope, new Map([[ref, source]]), new Map([[ref, []]]), true)), transport, scope, ref)
    db.run("INSERT INTO observation_access VALUES (?,?,?,?,?,?,?,?,unixepoch()+120)", [
      scope.org,
      scope.environment,
      scope.tenant,
      scope.actor,
      ref,
      JSON.stringify(source),
      1,
      inferenceDigest(state, tasks, uri),
    ])
    const { decisions } = await inbox.predict(ref, tasks, run, uri)
    console.log(ref, Object.fromEntries(Object.entries(decisions).map(([name, { choice, confidence }]) => [name, [choice, confidence]])))
  }
})
