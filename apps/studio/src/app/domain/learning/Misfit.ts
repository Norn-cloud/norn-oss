import { VERDICTS, type Verdict } from "./Episode.ts"
import { DecodeError, decoding, isJson, obj, type Decoded, type Json } from "./Read.ts"
import { day, percent } from "./Words.ts"

export const MISFIT_UNAVAILABLE = "This cell doesn't serve the learning.misfit_by_law question yet."
export const TRIAGE_TREND_UNAVAILABLE = "This cell doesn't serve the learning.triage_over_time question yet."

export interface RateFigure {
  readonly exact: string | null
  readonly percent: string | null
  readonly plotPercent: number | null
  readonly numerator: string | null
  readonly denominator: string | null
  readonly suppressed: boolean
}

export interface MisfitLawRow {
  readonly lawId: string
  readonly override: RateFigure | null
  readonly exception: RateFigure | null
  readonly episodeCount: string | null
}

export interface AnswerMeta {
  readonly freshness: string
  readonly complete: boolean
  readonly knownAsOf: string
  readonly nowMs: number
  readonly exclusionCount: number
}

export interface CountFigure {
  readonly status: "value" | "suppressed" | "unknown"
  readonly exact: string | null
  readonly plot: number | null
}

export interface TriageWeekRow {
  readonly weekStart: string
  readonly label: string
  readonly counts: Readonly<Record<Verdict, CountFigure>>
  readonly total: string | null
  readonly anySuppressed: boolean
}

interface ExactDecimal {
  readonly coeff: bigint
  readonly exp: number
}

const JSON_DECIMAL = /^(-?)(0|[1-9]\d*)(?:\.(\d+))?(?:[eE]([+-]?\d+))?$/
const MAX_EXP = 10_000
const MAX_INT_EXP = 1_000

export const parseExactDecimal = (token: string): ExactDecimal | null => {
  const match = JSON_DECIMAL.exec(token)
  if (match === null) return null
  const [, sign = "", whole = "0", frac = "", expText] = match
  const expNum = expText === undefined ? 0 : Number(expText)
  if (!Number.isSafeInteger(expNum) || Math.abs(expNum) > MAX_EXP) return null
  const rawCoeff = BigInt(whole + frac)
  if (rawCoeff === 0n) return { coeff: 0n, exp: 0 }
  const exp = expNum - frac.length
  if (Math.abs(exp) > MAX_EXP) return null
  return { coeff: sign === "-" ? -rawCoeff : rawCoeff, exp }
}

const compareDecimal = (a: ExactDecimal, b: ExactDecimal): number => {
  if (a.exp === b.exp) return a.coeff < b.coeff ? -1 : a.coeff > b.coeff ? 1 : 0
  const [x, y] = a.exp > b.exp ? [a.coeff * 10n ** BigInt(a.exp - b.exp), b.coeff] : [a.coeff, b.coeff * 10n ** BigInt(b.exp - a.exp)]
  return x < y ? -1 : x > y ? 1 : 0
}

const plainDecimal = (dec: ExactDecimal): string => {
  if (dec.coeff === 0n) return "0"
  const neg = dec.coeff < 0n
  const digits = (neg ? -dec.coeff : dec.coeff).toString()
  if (dec.exp >= 0) return `${neg ? "-" : ""}${digits}${"0".repeat(dec.exp)}`
  const scale = -dec.exp
  if (digits.length <= scale) return `${neg ? "-" : ""}0.${"0".repeat(scale - digits.length)}${digits}`
  const split = digits.length - scale
  return `${neg ? "-" : ""}${digits.slice(0, split)}.${digits.slice(split)}`
}

export const parseExactNonNegInt = (token: string): bigint | null => {
  const dec = parseExactDecimal(token)
  if (dec === null || dec.coeff < 0n) return null
  if (dec.exp >= 0) return dec.exp > MAX_INT_EXP ? null : dec.coeff * 10n ** BigInt(dec.exp)
  if (-dec.exp > MAX_INT_EXP) return null
  const factor = 10n ** BigInt(-dec.exp)
  return dec.coeff % factor === 0n ? dec.coeff / factor : null
}

const ratioCompare = (a: RateFigure, b: RateFigure): number => {
  const an = a.numerator === null ? null : parseExactNonNegInt(a.numerator)
  const ad = a.denominator === null ? null : parseExactNonNegInt(a.denominator)
  const bn = b.numerator === null ? null : parseExactNonNegInt(b.numerator)
  const bd = b.denominator === null ? null : parseExactNonNegInt(b.denominator)
  if (an === null || ad === null || bn === null || bd === null || ad === 0n || bd === 0n) return 0
  const lhs = an * bd
  const rhs = bn * ad
  return lhs < rhs ? -1 : lhs > rhs ? 1 : 0
}

export const compareRateFigures = (a: RateFigure | null, b: RateFigure | null): number => {
  const aDec = a !== null && !a.suppressed && a.exact !== null ? parseExactDecimal(a.exact) : null
  const bDec = b !== null && !b.suppressed && b.exact !== null ? parseExactDecimal(b.exact) : null
  if (aDec === null || a === null) return bDec === null ? 0 : -1
  if (bDec === null || b === null) return 1
  return compareDecimal(aDec, bDec) || ratioCompare(a, b)
}

const compareLawId = (a: string, b: string): number => (a < b ? -1 : a > b ? 1 : 0)

export const compareMisfitRows = (a: MisfitLawRow, b: MisfitLawRow): number =>
  compareRateFigures(b.override, a.override) || compareRateFigures(b.exception, a.exception) || compareLawId(a.lawId, b.lawId)

export const topRateRow = (rows: readonly MisfitLawRow[], pickRate: (row: MisfitLawRow) => RateFigure | null): MisfitLawRow | undefined => {
  let best: MisfitLawRow | undefined
  for (const row of rows) {
    const figure = pickRate(row)
    if (figure === null || figure.suppressed || figure.exact === null) continue
    if (best === undefined) {
      best = row
      continue
    }
    const cmp = compareRateFigures(figure, pickRate(best))
    if (cmp > 0 || (cmp === 0 && compareLawId(row.lawId, best.lawId) < 0)) best = row
  }
  return best
}

interface AnswerRow {
  readonly key: string
  readonly bucket: unknown
  readonly value: string | null
  readonly totals: readonly string[]
  readonly members: readonly string[]
  readonly suppressed: boolean
  readonly memberCount: string | null
}

interface AnswerEnvelope {
  readonly rows: readonly AnswerRow[]
  readonly meta: AnswerMeta
}

const token = (value: unknown, at: string): string => {
  if (typeof value === "string" && JSON_DECIMAL.test(value)) return value
  if (typeof value === "number" && Number.isFinite(value)) return String(value)
  throw new DecodeError(`${at} is not a number`)
}

const nonNegInt = (value: unknown, at: string): bigint => {
  const parsed = parseExactNonNegInt(token(value, at))
  if (parsed === null) throw new DecodeError(`${at} is not a non-negative integer`)
  return parsed
}

const envelopeOf = (document: unknown): AnswerEnvelope => {
  const doc = obj(document, "")
  if (typeof doc["complete"] !== "boolean") throw new DecodeError("/complete must be a boolean")
  if (typeof doc["effectiveAsOf"] !== "string" || doc["effectiveAsOf"] === "") throw new DecodeError("/effectiveAsOf must be a timestamp string")
  if (typeof doc["freshness"] !== "string") throw new DecodeError("/freshness must be text")
  const knownAsOf = nonNegInt(doc["knownAsOf"], "/knownAsOf")
  const nowMs = nonNegInt(doc["nowMs"], "/nowMs")
  const exclusions = obj(doc["exclusions"], "/exclusions")
  const rows = Object.entries(obj(doc["rows"], "/rows")).map(([key, raw]): AnswerRow => {
    const row = obj(raw, `/rows/${key}`)
    const suppressed = row["suppressed"] === undefined ? false : row["suppressed"]
    if (typeof suppressed !== "boolean") throw new DecodeError(`/rows/${key}/suppressed must be a boolean`)
    const totalsRaw: unknown = row["totals"]
    if (!Array.isArray(totalsRaw)) throw new DecodeError(`/rows/${key}/totals must be a list`)
    const totals = totalsRaw.map((entry: unknown, index) => token(entry, `/rows/${key}/totals/${index}`))
    const value = row["value"] === null || row["value"] === undefined ? null : token(row["value"], `/rows/${key}/value`)
    if (suppressed && (value !== null || totals.length !== 0)) throw new DecodeError(`/rows/${key} is suppressed but carries a value or totals`)
    const members: Json = isJson(row["members"]) ? row["members"] : {}
    const memberCount = row["memberCount"] === undefined || row["memberCount"] === null ? null : nonNegInt(row["memberCount"], `/rows/${key}/memberCount`)
    if (memberCount !== null && memberCount < BigInt(Object.keys(members).length)) throw new DecodeError(`/rows/${key}/memberCount is smaller than /rows/${key}/members`)
    return { key, bucket: row["bucket"], value, totals, members: Object.keys(members), suppressed, memberCount: memberCount === null ? null : memberCount.toString() }
  })
  return { rows, meta: { freshness: doc["freshness"], complete: doc["complete"], knownAsOf: knownAsOf.toString(), nowMs: Number(nowMs), exclusionCount: Object.keys(exclusions).length } }
}

const rateOf = (row: AnswerRow): { readonly figure: RateFigure; readonly denominator: bigint | null } => {
  if (row.suppressed) return { figure: { exact: null, percent: null, plotPercent: null, numerator: null, denominator: null, suppressed: true }, denominator: null }
  const path = `/rows/${row.key}`
  if (row.totals.length !== 0 && row.totals.length !== 2) throw new DecodeError(`${path}/totals must have 0 or 2 entries for a rate`)
  const [numToken, denToken] = row.totals
  const numerator = numToken === undefined ? null : parseExactNonNegInt(numToken)
  const denominator = denToken === undefined ? null : parseExactNonNegInt(denToken)
  if (numToken !== undefined && numerator === null) throw new DecodeError(`${path}/totals/0 is not a non-negative integer count`)
  if (denToken !== undefined && denominator === null) throw new DecodeError(`${path}/totals/1 is not a non-negative integer count`)
  if (row.value === null) {
    if (denominator !== null && denominator > 0n) throw new DecodeError(`${path}/value is null on a non-suppressed row with positive denominator`)
    return { figure: { exact: null, percent: null, plotPercent: null, numerator: numerator?.toString() ?? null, denominator: denominator?.toString() ?? null, suppressed: false }, denominator }
  }
  if (denominator === 0n) throw new DecodeError(`${path}/value must be null when denominator is zero`)
  const dec = parseExactDecimal(row.value)
  if (dec === null || dec.coeff < 0n) throw new DecodeError(`${path}/value is not a non-negative decimal rate`)
  const plot = Number(row.value)
  return {
    figure: {
      exact: row.value,
      percent: percent(plainDecimal(dec)),
      plotPercent: Number.isFinite(plot) ? Math.round(plot * 1000) / 10 : null,
      numerator: numerator?.toString() ?? null,
      denominator: denominator?.toString() ?? null,
      suppressed: false,
    },
    denominator,
  }
}

export interface MisfitBoard {
  readonly rows: readonly MisfitLawRow[]
  readonly meta: AnswerMeta
}

export const decodeMisfitByLaw = (document: unknown): Decoded<MisfitBoard> =>
  decoding(() => {
    const answer = envelopeOf(document)
    const byLaw = new Map<string, { override: RateFigure | null; exception: RateFigure | null; episodes: bigint | null }>()
    for (const row of answer.rows) {
      const b = row.bucket
      const [lawId, signal] = Array.isArray(b) && b.length === 2 && typeof b[0] === "string" && b[0] !== "" && (b[1] === "override" || b[1] === "exception")
        ? [b[0], b[1] === "override" ? "override" : "exception"]
        : typeof b === "string" && b !== ""
          ? [b, "override"]
          : [null, null]
      if (lawId === null) throw new DecodeError(`/rows/${row.key}/bucket must be [lawId, "override"|"exception"] or lawId`)
      const { figure, denominator } = rateOf(row)
      const entry = byLaw.get(lawId) ?? { override: null, exception: null, episodes: null }
      if (signal === "override") {
        if (entry.override !== null) throw new DecodeError(`duplicate override bucket for ${lawId}`)
        entry.override = figure
      } else {
        if (entry.exception !== null) throw new DecodeError(`duplicate exception bucket for ${lawId}`)
        entry.exception = figure
      }
      const episodes = denominator ?? (row.memberCount === null ? BigInt(row.members.length) : BigInt(row.memberCount))
      entry.episodes = entry.episodes === null || episodes > entry.episodes ? episodes : entry.episodes
      byLaw.set(lawId, entry)
    }
    const rows = [...byLaw.entries()]
      .map(([lawId, entry]): MisfitLawRow => ({ lawId, override: entry.override, exception: entry.exception, episodeCount: entry.episodes === null ? null : entry.episodes.toString() }))
      .sort(compareMisfitRows)
    return { rows, meta: answer.meta }
  })

const UNKNOWN_COUNT: CountFigure = { status: "unknown", exact: null, plot: null }
const ISO_DATE = /^\d{4}-\d{2}-\d{2}$/

const isWeekStart = (value: string): boolean => {
  if (!ISO_DATE.test(value)) return false
  const parsed = Date.parse(`${value}T00:00:00Z`)
  return !Number.isNaN(parsed) && new Date(parsed).toISOString().slice(0, 10) === value
}

export interface TriageTrend {
  readonly weeks: readonly TriageWeekRow[]
  readonly meta: AnswerMeta
}

export const decodeTriageOverTime = (document: unknown): Decoded<TriageTrend> =>
  decoding(() => {
    const answer = envelopeOf(document)
    const byWeek = new Map<string, Map<Verdict, { readonly figure: CountFigure; readonly count: bigint | null }>>()
    for (const row of answer.rows) {
      const b = row.bucket
      const weekStart = Array.isArray(b) && b.length === 2 && typeof b[0] === "string" && isWeekStart(b[0]) ? b[0] : null
      const verdict = Array.isArray(b) ? VERDICTS.find((candidate) => candidate === b[1]) : undefined
      if (weekStart === null || verdict === undefined) throw new DecodeError(`/rows/${row.key}/bucket must be [YYYY-MM-DD, verdict]`)
      const week = byWeek.get(weekStart) ?? new Map<Verdict, { readonly figure: CountFigure; readonly count: bigint | null }>()
      if (week.has(verdict)) throw new DecodeError(`duplicate triage bucket for ${weekStart} / ${verdict}`)
      if (row.suppressed) {
        week.set(verdict, { figure: { status: "suppressed", exact: null, plot: null }, count: null })
      } else {
        if (row.value === null) throw new DecodeError(`/rows/${row.key}/value is null on a non-suppressed count`)
        const count = parseExactNonNegInt(row.value)
        if (count === null) throw new DecodeError(`/rows/${row.key}/value is not a non-negative integer count`)
        if (row.totals.length > 1) throw new DecodeError(`/rows/${row.key}/totals must have 0 or 1 entry for a count`)
        const [total] = row.totals
        if (total !== undefined && parseExactNonNegInt(total) !== count) throw new DecodeError(`/rows/${row.key}/totals/0 contradicts /rows/${row.key}/value`)
        week.set(verdict, { figure: { status: "value", exact: count.toString(), plot: Number(count) }, count })
      }
      byWeek.set(weekStart, week)
    }
    const weeks = [...byWeek.entries()]
      .sort(([a], [b]) => a.localeCompare(b))
      .map(([weekStart, entries]): TriageWeekRow => {
        const figureOf = (verdict: Verdict): CountFigure => entries.get(verdict)?.figure ?? UNKNOWN_COUNT
        const counts: Record<Verdict, CountFigure> = { exception: figureOf("exception"), noise: figureOf("noise"), pattern: figureOf("pattern"), gap: figureOf("gap") }
        const anySuppressed = VERDICTS.some((v) => counts[v].status === "suppressed")
        const anyUnknown = VERDICTS.some((v) => counts[v].status === "unknown")
        const total = anySuppressed || anyUnknown ? null : VERDICTS.reduce((sum, v) => sum + (entries.get(v)?.count ?? 0n), 0n).toString()
        return { weekStart, label: day(`${weekStart}T00:00:00Z`), counts, total, anySuppressed }
      })
    return { weeks, meta: answer.meta }
  })
