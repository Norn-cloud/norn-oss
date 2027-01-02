import { requirePresentation } from "./cardinality.ts"

export function words(text: string) {
  return (
    text
      .replace(/(\p{Ll})(\p{Lu})/gu, "$1 $2")
      .normalize("NFKD")
      .toLowerCase()
      .replace(/[\p{M}ـ]/gu, "")
      .replace(/ى/g, "ي")
      .replace(/ة/g, "ه")
      .replace(/[٠-٩۰-۹]/g, (c) => String(c.charCodeAt(0) & 15))
      .replace(/(?<=\d)[,٬](?=\d{3}(?:\D|$))/gu, "")
      .replace(/(?<=\d)٫(?=\d)/gu, ".")
      .match(/(?<![\p{L}\p{N}])-?\d+\.\d+|[\p{L}\p{N}]+/gu) ?? []
  )
    .map((token) => (token.includes(".") ? token.replace(/0+$/, "").replace(/\.$/, "") : token))
    .join(" ")
}

function arabicSubject(token: string) {
  return token.replace(/^(?:[وفبك]?ال|لل)(?=\p{Script=Arabic}{3,}$)/u, "")
}

function grams(token: string) {
  const letters = Array.from(" " + token + " ")
  const out = new Set<string>()
  for (let i = 0; i + 2 < letters.length; i++) out.add(letters.slice(i, i + 3).join(""))
  return out
}

function ranker(raw: string, documents: readonly string[][] = [], all = false) {
  const query = words(raw)
  if (!query) return (_values: string[]) => 1
  const parts = [...new Set(query.split(" "))].slice(-16)
  const longer = parts.filter((word) => word.length > 2 || /\p{N}/u.test(word))
  const tokens = all || !longer.length ? parts : longer
  const identifier = tokens.some((token) => /\p{N}/u.test(token)) && tokens.length <= 3
  const prepared = new Map<string, string>()
  function prepare(term: string) {
    const known = prepared.get(term)
    if (known !== undefined) return known
    const text = words(term.slice(0, 512))
    if (prepared.size < 4096) prepared.set(term, text)
    return text
  }
  const occurrences = new Map<string, number>()
  for (const document of documents) {
    const present = new Set(document.flatMap((term) => prepare(term).split(" ")))
    for (const token of tokens) if (present.has(token)) occurrences.set(token, (occurrences.get(token) ?? 0) + 1)
  }
  const features = tokens.map((token) => ({
    token,
    subject: /^\p{Script=Arabic}{3,}$/u.test(token) ? arabicSubject(token) : "",
    weight: 1 + Math.log((1 + documents.length) / (1 + (occurrences.get(token) ?? 0))),
    tri: token.length >= 4 && !/\p{N}/u.test(token) ? grams(token) : null,
  }))
  const mass = features.reduce((n, f) => n + f.weight, 0)
  const memo = new Map<string, number[]>()
  function similarities(part: string) {
    const cached = memo.get(part)
    if (cached) return cached
    let letters: Set<string> | undefined
    const scores = features.map(({ token, tri, subject }) => {
      if (token === part) return 1
      if (/^-?\d+$/.test(token) && part.startsWith(token + ".")) return 1
      if (/\p{N}/u.test(part) || /\p{N}/u.test(token)) return 0
      if (subject && subject === arabicSubject(part)) return 0.96
      if (token.length >= 4 && (part + "s" === token || token + "s" === part)) return 0.94
      if (token.length >= 2 && part.startsWith(token)) return 0.88
      if (token.length >= 4 && part.includes(token)) return 0.72
      if (!tri || part.length < 4 || Math.abs(part.length - token.length) > 3) return 0
      if (part.length === token.length) {
        let i = 0
        while (part[i] === token[i] && i < part.length) i++
        if (part[i] === token[i + 1] && part[i + 1] === token[i] && part.slice(i + 2) === token.slice(i + 2))
          return 0.79
      }
      letters ??= grams(part)
      let common = 0
      for (const g of tri) if (letters.has(g)) common++
      const cosine = common / Math.sqrt(tri.size * letters.size)
      return cosine >= 0.55 ? cosine * 0.8 : 0
    })
    if (memo.size < 4096) memo.set(part, scores)
    return scores
  }
  return (values: string[]) => {
    let phrase = 0
    const best = features.map(() => 0)
    for (const value of values) {
      const term = prepare(value)
      if (!term) continue
      if (query === term) return 120
      if (term.length >= 3 && (" " + query + " ").includes(" " + term + " "))
        phrase = Math.max(phrase, 76 + Math.min(16, term.length))
      if ((" " + term + " ").includes(" " + query + " ")) phrase = Math.max(phrase, 100)
      for (const part of term.split(" ")) {
        const similarity = similarities(part)
        for (let i = 0; i < features.length; i++) best[i] = Math.max(best[i]!, similarity[i]!)
      }
    }
    if (all && best.some((n) => !n)) return 0
    if ((identifier || all) && features.some((f, i) => /\p{N}/u.test(f.token) && best[i] !== 1)) return 0
    const match = features.reduce((n, f, i) => n + f.weight * best[i]!, 0)
    const extra = Math.max(0, best.filter((n) => n === 1).length - 1)
    return Math.max(phrase, Math.min(115, Math.round((86 * match) / mass + extra * 14)))
  }
}

export type ReviewIndexRow = {
  id: string
  title: string
  subtitle: string
  icon: string
  tone: string
  terms: string[]
}

export function reviewEntry(row: Omit<ReviewIndexRow, "terms">, terms: readonly string[]): ReviewIndexRow {
  if (!row.id.trim() || !row.title.trim()) throw Error("Missing record label")
  return {
    id: row.id,
    title: row.title,
    subtitle: row.subtitle,
    icon: row.icon,
    tone: row.tone,
    terms: [...new Set(terms.filter((value) => value.trim().length > 0))],
  }
}

function indexRow(value: unknown): value is ReviewIndexRow {
  if (typeof value !== "object" || value === null) return false
  const item = value as Partial<ReviewIndexRow>
  return (
    typeof item.id === "string" &&
    !!item.id.trim() &&
    typeof item.title === "string" &&
    !!item.title.trim() &&
    typeof item.subtitle === "string" &&
    typeof item.icon === "string" &&
    typeof item.tone === "string" &&
    Array.isArray(item.terms) &&
    item.terms.every((term) => typeof term === "string")
  )
}

const limit = 24

export function reviewLookup(rows: unknown, query: unknown) {
  requirePresentation({ kind: "collection" }, "list-detail")
  if (
    !Array.isArray(rows) ||
    !rows.every(indexRow) ||
    typeof query !== "string" ||
    new Set(rows.map((row) => row.id)).size !== rows.length
  )
    throw Error("Invalid review directory")
  const text = words(query)
  if (query.trim() && (!text || text.split(" ").length > 16)) return { hits: [], limit }
  const terms = rows.map((row) => [row.title, row.subtitle, ...row.terms])
  const score = ranker(text, text ? terms : [], true)
  const hits = rows
    .map((row, i) => ({ row, score: score(terms[i]!) }))
    .filter((hit) => hit.score > 0)
    .sort((a, b) => b.score - a.score)
    .map(({ row }, index) => ({
      id: row.id,
      title: row.title,
      subtitle: row.subtitle,
      icon: row.icon,
      tone: row.tone,
      pageStart: index - (index % limit),
    }))
  return { hits, limit }
}

export type DirectoryRow = ReviewIndexRow & { type: string; version: number }
type DirectorySend = (path: string, init: RequestInit) => Promise<Response>
const directoryKey = (row: Pick<DirectoryRow,"type" | "id" | "version">) => JSON.stringify([row.type,row.id,row.version])

export function directoryLookup(rows: readonly DirectoryRow[], query: string) {
  const versions = new Map(rows.map(row => [row.id, row]))
  return reviewLookup(rows, query.trim().replace(/^@/, "")).hits.map(hit => versions.get(hit.id)!)
}

type DirectoryMatches = { matches: DirectoryRow[]; related?: DirectoryRow[]; waiting?: boolean; prompt?: string; corrected?: boolean }

function respelled(rows: readonly DirectoryRow[], local: readonly DirectoryRow[], text: string, corrections: unknown): DirectoryMatches | undefined {
  if (!Array.isArray(corrections) || !corrections.length) return
  const spelling = new Map<string, string>()
  for (const fix of corrections) {
    if (typeof fix?.word !== "string" || typeof fix.read_as !== "string") return
    spelling.set(fix.word, fix.read_as)
  }
  const used: string[] = []
  const typed: string[] = []
  const query = words(text).split(" ").map((word) => {
    const read = spelling.get(word.replace(/^ال(?=.{3})/u, ""))
    if (read) {
      used.push(read)
      typed.push(arabicSubject(word).replace(/(?<=.{3})s$/, ""))
    }
    return read ?? word
  })
  if (local.some((row) => {
    const held = words([row.title, row.subtitle, ...row.terms].join(" "))
    return typed.every((word) => held.includes(word))
  })) return
  const matches = used.length ? directoryLookup(rows, query.join(" ")) : []
  return matches.length ? { matches, prompt: "Showing results for " + used.join(", "), corrected: true } : undefined
}

export async function rankedDirectory(rows: readonly DirectoryRow[], query: string, send?: DirectorySend,
  signal?:AbortSignal, byMeaning = false): Promise<DirectoryMatches> {
  const local = directoryLookup(rows, query)
  const hits = { matches: local }
  const text = query.trim().replace(/^@/, "")
  if (!send || !text || text.length > 200) return hits
  const response = await send("/v2/search/query", {
    method:"POST", headers:{"content-type":"application/json"}, body:JSON.stringify({text, ...(byMeaning ? {related:true} : {})}),
    ...(signal ? {signal} : {}),
  }).catch(() => undefined)
  if (response && [401,403,409].includes(response.status)) throw Error("Directory access changed")
  if (!response?.ok) return hits
  const index = await response.json().catch(() => null)
  if (!Array.isArray(index?.hits) || index.hits.length > 24 ||
      Object.keys(index).some((key) => !["hits", "corrections", "related", "waiting"].includes(key))) return hits
  const close = index.related ?? []
  const named = (hit: any) => hit && Object.keys(hit).length === 3 && typeof hit.id === "string" &&
    typeof hit.type === "string" && Number.isSafeInteger(hit.version)
  if (!Array.isArray(close) || ![...index.hits, ...close].every(named)) return hits
  const rank = new Map<string,number>(index.hits.map((hit: DirectoryRow, i: number) => [directoryKey(hit), i]))
  const found = respelled(rows, local, text, index.corrections) ?? { matches: local.sort((a,b) => (rank.get(directoryKey(a)) ?? 24) - (rank.get(directoryKey(b)) ?? 24)) }
  const related = close.flatMap((hit: DirectoryRow) => rows.filter((row) => directoryKey(row) === directoryKey(hit)))
    .filter((row: DirectoryRow) => !found.matches.includes(row))
  return { ...found, ...(related.length ? { related } : {}), ...(index.waiting === true ? { waiting: true } : {}) }
}
