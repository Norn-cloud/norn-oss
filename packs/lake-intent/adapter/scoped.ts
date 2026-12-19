import type { Database } from "bun:sqlite"
import { createHttpTransport, type NornTransport } from "../../../tools/norn-ts/src/client/http.ts"
import { classify, type Inference } from "./decide.ts"
import type { Tasks } from "./phrases.ts"
import { resolver, scopedReader, sha, type Observation, type Scope, type Target } from "./resolve.ts"
import { propose } from "./review.ts"

export const schema = `CREATE TABLE IF NOT EXISTS observation_access (
  org TEXT NOT NULL, environment TEXT NOT NULL, tenant TEXT NOT NULL, actor TEXT NOT NULL,
  ref TEXT NOT NULL, source TEXT NOT NULL CHECK(length(cast(source as blob)) <= 2097152),
  complete INTEGER NOT NULL CHECK(complete IN (0,1)),
  inference_digest TEXT, expires INTEGER NOT NULL,
  PRIMARY KEY(org, environment, tenant, actor, ref)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS candidate_access (
  org TEXT NOT NULL, environment TEXT NOT NULL, tenant TEXT NOT NULL, actor TEXT NOT NULL,
  ref TEXT NOT NULL, target TEXT NOT NULL, revision TEXT NOT NULL, signals TEXT NOT NULL CHECK(length(cast(signals as blob)) <= 16384),
  PRIMARY KEY(org, environment, tenant, actor, ref, target),
  FOREIGN KEY(org, environment, tenant, actor, ref)
    REFERENCES observation_access(org, environment, tenant, actor, ref) ON DELETE CASCADE
) WITHOUT ROWID`

type Grant = { source: string; complete: number; inference_digest: string | null; expires: number }
type Session = {
  principal: Readonly<Scope>
  baseUrl: string
  bearer: string
}

function unavailable(): never {
  throw Error("Unavailable")
}

const fields = { "image/png": "images", "video/mp4": "videos", "audio/wav": "audio" } as const
function attachment(uri: string) {
  if (typeof uri !== "string" || uri.length > 15 * 1024 * 1024) unavailable()
  const mime = /^data:(image\/png|video\/mp4|audio\/wav);base64,/.exec(uri)?.[1] as keyof typeof fields | undefined
  if (!mime) unavailable()
  const encoded = uri.slice(uri.indexOf(",") + 1)
  const bytes = Buffer.from(encoded, "base64")
  if (!bytes.length || bytes.toString("base64") !== encoded) unavailable()
  return { digest: sha(bytes), mime, media: { [fields[mime]]: [uri] } }
}

export function inferenceDigest(state: string, tasks: Tasks, uri?: string) {
  const part = uri === undefined ? null : attachment(uri)
  return sha(JSON.stringify(["clef-omni", tasks, state, part?.mime, part?.digest]))
}

const disclosures = new WeakMap<Database, Promise<void>>()

function disclose<T>(db: Database, read: () => Promise<T>) {
  const prior = disclosures.get(db) ?? Promise.resolve()
  const next = prior.then(read)
  disclosures.set(
    db,
    next.then(
      () => {},
      () => {},
    ),
  )
  return next
}

export function scopedInbox(db: Database, { principal, baseUrl, bearer }: Session) {
  if (!db.query<{ foreign_keys: number }, []>("PRAGMA foreign_keys").get()?.foreign_keys) unavailable()
  const scope = Object.freeze({ ...principal })
  const { org, environment, tenant, actor } = scope
  const endpoint = new URL(baseUrl)
  if (
    endpoint.search ||
    endpoint.hash ||
    endpoint.username ||
    endpoint.password ||
    (endpoint.protocol !== "https:" && !(endpoint.protocol === "http:" && endpoint.hostname === "127.0.0.1"))
  )
    unavailable()
  const headers = { authorization: bearer }
  const transport = createHttpTransport({ baseUrl, orgId: org, environmentId: environment, headers })
  const query = db.query<Grant, [string, string, string, string, string]>(
    `SELECT source,complete,inference_digest,expires FROM observation_access
      WHERE org=? AND environment=? AND tenant=? AND actor=? AND ref=? AND expires>unixepoch()`,
  )
  const candidatesFor = db.query<
    { target: string; revision: string; signals: string },
    [string, string, string, string, string]
  >(
    `SELECT target,revision,signals FROM candidate_access
      WHERE org=? AND environment=? AND tenant=? AND actor=? AND ref=? ORDER BY target LIMIT 33`,
  )
  const grant = db.transaction((ref: string) => {
    const row = query.get(org, environment, tenant, actor, ref) ?? unavailable()
    const candidates = candidatesFor.all(org, environment, tenant, actor, ref)
    if (candidates.length > 32) unavailable()
    return { ...row, candidates }
  })

  async function reveal(type: string, id: string, property: string, version: string) {
    if (!/^[a-zA-Z0-9_:-]{1,256}$/.test(id)) unavailable()
    const row = (await transport.load(type, id).catch(unavailable)) as Record<string, unknown>
    if (
      row?.scope !== org + "/" + environment ||
      row.id !== id ||
      row.objectType !== type ||
      row.withheld !== false ||
      String(row.version) !== version
    )
      unavailable()
    const purpose = "Scoped observation review"
    const path =
      endpoint.href.replace(/\/+$/, "") + "/v1/objects/" + type + "/" + encodeURIComponent(id) + "/reveal"
    const params = new URLSearchParams({ orgId: org, environmentId: environment })
    const response = await fetch(path + "?" + params, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json" },
      redirect: "error",
      signal: AbortSignal.timeout(5000),
      body: JSON.stringify({ property, purpose, idempotencyKey: crypto.randomUUID() }),
    }).catch(unavailable)
    if (!response.ok) unavailable()
    const result = (await response.json().catch(unavailable)) as Record<string, unknown>
    const receipt = result.receipt as Record<string, unknown> | undefined
    if (
      receipt?.actor !== "user:" + actor ||
      receipt.id !== id ||
      receipt.objectType !== type ||
      receipt.property !== property ||
      receipt.purpose !== purpose ||
      String(receipt.version) !== version ||
      typeof result.value !== "string"
    )
      unavailable()
    return result.value
  }

  function open(ref: string, revision?: string, attachmentDigest?: string) {
    return disclose(db, () => readGranted(ref, revision, attachmentDigest))
  }

  async function readGranted(ref: string, revision?: string, attachmentDigest?: string) {
    const row = grant(ref)
    const source: Observation = JSON.parse(row.source)
    const candidates = row.candidates
    if (revision !== undefined && row.inference_digest !== revision) unavailable()
    if (attachmentDigest !== undefined && source.digest !== attachmentDigest) unavailable()
    const sources = new Map([[ref, source]])
    const targets: Target[] = []
    const adapter = resolver(scopedReader(scope, sources, new Map([[ref, targets]]), row.complete === 1))
    const { id } = adapter.inspect(scope, ref)
    const { record, occurredOn, recordedAt, extractor } = source
    const locator = JSON.stringify({ source: source.source, record, occurredOn, recordedAt, extractor })
    const snapshot = JSON.stringify(row)
    const current = () => {
      if (JSON.stringify(grant(ref)) !== snapshot) unavailable()
    }
    if ((await reveal("inbox.Observation", id, "digest", "1")) !== source.digest) unavailable()
    current()
    if ((await reveal("inbox.Observation", id, "locator", "1")) !== locator) unavailable()
    for (const { target: id, revision, signals } of candidates) {
      current()
      const label = await reveal("inbox.Target", id, "title", revision)
      targets.push({ id, revision, signals: JSON.parse(signals), label })
    }
    current()
    return { adapter, current, snapshot }
  }

  return {
    async inspect(ref: string) {
      const { adapter, current } = await open(ref)
      current()
      const { id, revision, reason, options } = adapter.inspect(scope, ref)
      return { id, revision, reason, options }
    },
    async predict(ref: string, tasks: Tasks, run: Inference, uri?: string) {
      tasks = structuredClone(tasks)
      const part = uri === undefined ? undefined : attachment(uri)
      const source: Observation = JSON.parse(grant(ref).source)
      const state = part ? "Classify the attached message." : source.segments.map((s) => s.text).join("\n")
      if (!state.trim()) unavailable()
      const revision = inferenceDigest(state, tasks, uri)
      const { adapter, current, snapshot } = await open(ref, revision, part?.digest)
      const result = await classify(
        adapter,
        scope,
        ref,
        () => {
          current()
          return { revision, tasks, state, ...(part ? { media: part.media } : {}) }
        },
        run,
      )
      if ((await open(ref, revision, part?.digest)).snapshot !== snapshot) unavailable()
      return result
    },
    async review(ref: string, revision: string, target: string, definitionsVersion: number) {
      const { adapter, current, snapshot } = await open(ref)
      current()
      const guarded: NornTransport = {
        ...transport,
        submit: (...args) => {
          current()
          return transport.submit(...args)
        },
        review: (...args) => {
          current()
          return transport.review?.(...args) ?? unavailable()
        },
      }
      const result = await propose(adapter, guarded, scope, { ref, revision, target, definitionsVersion })
      if ((await open(ref)).snapshot !== snapshot) unavailable()
      return result
    },
  }
}
