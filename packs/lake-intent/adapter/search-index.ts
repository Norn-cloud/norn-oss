import { dictionary, readable } from "./search-language.ts"
import { safeId } from "./search-records.ts"

const depth = 8
type IndexHit = { type: string; id: string; version: number; boost: number }
export type IndexState = "unused" | "missing" | "empty" | "ranked" | "denied" | "unavailable"
export type Candidates = { state: IndexState; hits: IndexHit[] }

export async function indexCandidates(
  text: string,
  send: (path: string, init: RequestInit) => Promise<Response>,
): Promise<Candidates> {
  const index = await send("/v2/search/query", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({
      query: {
        mode: "hybrid_rrf",
        text,
        substring: text.length >= 3 ? text : null,
        filters: [],
        top_k: depth,
        include_snippets: false,
      },
    }),
    signal: AbortSignal.timeout(600),
  }).catch(() => undefined)
  if (index?.status === 401) throw Error("Session expired")
  if (index?.status === 403) return { state: "denied", hits: [] }
  if (index?.status === 404 || index?.status === 405) return { state: "missing", hits: [] }
  const unavailable: Candidates = { state: "unavailable", hits: [] }
  if (!index?.ok) return unavailable
  const result: unknown = await index.json().catch(() => null)
  if (!dictionary(result) || !Array.isArray(result.hits) || result.hits.length > depth) return unavailable
  const hits: IndexHit[] = []
  for (const raw of result.hits) {
    if (
      !dictionary(raw) ||
      !safeId(raw.object_id) ||
      !readable(raw.object_type) ||
      typeof raw.version !== "number" ||
      !Number.isSafeInteger(raw.version) ||
      raw.version < 1
    )
      return unavailable
    hits.push({ type: raw.object_type, id: raw.object_id, version: raw.version, boost: depth - hits.length })
  }
  return { state: hits.length ? "ranked" : "empty", hits }
}
