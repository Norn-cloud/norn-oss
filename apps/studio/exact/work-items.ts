import { localInstant } from "./record-model.ts"
import type { DetailLayers } from "./generated-detail.ts"
import type { Cardinality } from "./cardinality.ts"
import type { WorkCommand } from "./studio-boundary.ts"
import { isArabic, months } from "./area-text.ts"
import type { WorkClock } from "./studio-schema.ts"
import type { ChangeText, FoundLimit } from "./rule-limits.ts"
import type { ItemView } from "./item-rows.ts"
import type { HistoryRow, RecordGroup, RecordLifecycle, RecordState, RecordTransition, RelatedGroup, TableColumn, TableRow } from "./record-surface.ts"

export function businessDay(timezone:string, now:Date):string {
  const fields = new Intl.DateTimeFormat("en", {
    timeZone:timezone, calendar:"iso8601", numberingSystem:"latn", year:"numeric", month:"2-digit", day:"2-digit",
  }).formatToParts(now)
  return ["year","month","day"].map(type => fields.find(item => item.type === type)!.value).join("-")
}

const arabicMonths = "يناير فبراير مارس أبريل مايو يونيو يوليو أغسطس سبتمبر أكتوبر نوفمبر ديسمبر".split(" ")
const rightToLeft = (text: string, language: string) => isArabic(language) ? "\u2067" + text + "\u2069" : text
const monthName = (index: number, language: string) => (isArabic(language) ? arabicMonths : months)[index]

export function timestamp(iso: string, language = "en") {
  const instant = /^\d{4}-\d\d-\d\dT\d\d:\d\d(?::\d\d(?:\.\d+)?)?(?:Z|[+-]\d\d:\d\d)$/.test(iso) ? Date.parse(iso) : NaN
  if (!Number.isFinite(instant)) return iso
  if (new Date(instant).getTimezoneOffset() !== 0) return localInstant(new Date(instant).toISOString(), language)
  const utc = new Date(instant), pad = (part: number) => String(part).padStart(2,"0")
  return rightToLeft(utc.getUTCDate() + " " + monthName(utc.getUTCMonth(), language) + " " + utc.getUTCFullYear() + (isArabic(language) ? "، " : ", ") +
    pad(utc.getUTCHours()) + ":" + pad(utc.getUTCMinutes()) + " UTC", language)
}

export function dayLabel(iso: string, language = "en") {
  const day = /^(\d{4})-(\d\d)-(\d\d)$/.exec(iso)
  if (!day || !Number.isFinite(Date.parse(iso))) return iso
  return rightToLeft(Number(day[3]) + " " + monthName(Number(day[2]) - 1, language) + " " + day[1], language)
}

export function recordInitials(title:string) {
  const marks = title.normalize("NFC").trim().split(/\s+/).flatMap(word => {
    const first = word.replace(/^ال(?=\p{L}{2})/u,"").match(/\p{L}\p{M}*/u)?.[0]
    const initial = first?.toLocaleUpperCase().match(/^\p{L}\p{M}*/u)?.[0]
    return initial ? [initial] : []
  })
  const arabic = /^\p{Script=Arabic}/u
  return marks.filter(mark => arabic.test(mark) === arabic.test(marks[0] ?? "")).slice(0,2).join("")
}

export async function digest(value: unknown) {
  const bytes = new TextEncoder().encode(JSON.stringify(value))
  const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes))
  return Array.from(hash, byte => byte.toString(16).padStart(2, "0")).join("")
}

const minorDigits: Readonly<Record<string, number>> = {
  BIF:0, CLP:0, DJF:0, GNF:0, ISK:0, JPY:0, KMF:0, KRW:0, PYG:0, RWF:0, UGX:0, UYI:0, VND:0, VUV:0, XAF:0, XOF:0, XPF:0,
  BHD:3, IQD:3, JOD:3, KWD:3, LYD:3, OMR:3, TND:3, CLF:4, UYW:4,
}

export const isCurrency = (code: unknown): code is string => typeof code === "string" && /^[A-Z]{3}$/.test(code)

export function currencyDigits(currency: string) {
  if (!isCurrency(currency)) throw Error("Invalid currency")
  return minorDigits[currency] ?? 2
}

export function minorUnits(value: unknown, currency: string): bigint | undefined {
  const digits = currencyDigits(currency)
  const raw = typeof value === "number" && Number.isFinite(value) ? String(value) : value
  if (typeof raw !== "string") return undefined
  const parts = /^(-?)(0|[1-9]\d{0,14})(?:\.(\d{1,4}))?$/.exec(raw.trim())
  if (!parts) return undefined
  const [, sign, whole = "0", fraction = ""] = parts
  if (fraction.length > digits && /[1-9]/.test(fraction.slice(digits))) return undefined
  const minor = BigInt(whole) * 10n ** BigInt(digits) + BigInt(fraction.slice(0,digits).padEnd(digits,"0") || "0")
  return sign ? -minor : minor
}

export function money(minor: bigint | number, currency: string, signed = false) {
  const digits = currencyDigits(currency)
  if (typeof minor === "number" && !Number.isSafeInteger(minor)) throw Error("Invalid amount")
  const amount = BigInt(minor), size = amount < 0n ? -amount : amount
  const scale = 10n ** BigInt(digits)
  const whole = String(size / scale).replace(/\B(?=(\d{3})+(?!\d))/g, ",")
  const fraction = digits ? "." + String(size % scale).padStart(digits,"0") : ""
  const sign = amount < 0n ? "\u2212" : signed && amount > 0n ? "+" : ""
  return sign + (currency === "USD" ? "$" : currency + "\u00a0") + whole + fraction
}

export function moneyTotals(totals: ReadonlyMap<string, number>) {
  return [...totals].sort(([a],[b]) => a < b ? -1 : a > b ? 1 : 0).map(([currency,minor]) => money(minor,currency)).join(" · ")
}

export type CellRow = {
  id: string
  version: number
  values: Record<string, unknown>
  state: string
  revealable?: string[]
}

export const pendingName = "…"

export type WorkContext = {
  actor: string
  roles: readonly string[]
  practice: boolean
  clock?: WorkClock
  locale?: string
  assignees?: readonly { id: string; name: string }[]
  read: (objectType: string) => Promise<CellRow[]>
  names?: ReadonlyMap<string, string>
  people?: (action: string) => Promise<Record<string, { id: string; name: string }[]> | null>
}

export type Command = WorkCommand

export type WorkFieldKind = "text" | "int" | "decimal" | "bool" | "date" | "instant" | "duration" | "enum" |
  "currency" | "quantity" | "reference" | "json" | "money" | "rows"
export type WorkFieldOption = { id: string; label: string; unit?: string; fills?: WorkFormAnswer[] }

export type WorkColumn = { key: string; label: string; kind: WorkFieldKind; required: boolean; code: string; type: string; money: boolean; left: string; right: string; options: WorkFieldOption[] }

export type WorkFormField = {
  key: string
  label: string
  kind: WorkFieldKind
  required: boolean
  value: string
  unit?: string
  unitFrom?: string
  now?: string
  hint?: string
  code?: string
  detail?: string
  guarded?: boolean
  options?: WorkFieldOption[]
  columns?: WorkColumn[]
  summed?: string
  most?: number
}

export type WorkEffect = "irreversible" | "destructive" | "money" | "external" | "async"
export type WorkOutcome = { kind: "moves" | "records" | "uses" | "starts" | "updates" | "change" | "return"; value: string; detail: string }

export type FieldStart = { key: string; page: string; step: string; label: string }
export type FilledValue = { key: string; label: string; shown: string; value: string; stated: boolean; silent: boolean }
export type WorkFormAnswer = { key: string; value: string }
export type WorkFormValue = { value: string; answers: WorkFormAnswer[] }

export type Commits = (type: string, row: CellRow) => Promise<readonly number[]>

export type TypedKey = { type: string; field: string; where: { property: string; value: string | number }[] }

export type Offer = {
  bind?: (command: Command) => import("./work-pages.ts").WorkBinding
  action: string
  id: string
  label: string
  consequence: string
  field?: string
  fields?: WorkFormField[]
  choices?: { id: string; name: string }[]
  optional?: boolean
  primary?: boolean
  recovery?: boolean
  once?: boolean
  fresh?: string
  effects?: WorkEffect[]
  effectSummary?: string
  outcomes?: WorkOutcome[]
  numbered?: boolean
  typedKeys?: (answers: Readonly<Record<string, string>>, input: Command["input"]) => TypedKey[]
  adds?: FieldStart[]
  guarded?: boolean
  elsewhere?: boolean
  lands?: { page: string; binding: string }
  recall?: (commits: Commits) => Promise<Record<string, string | undefined>>
  items?: { type: string; view: (commits: Commits, rows?: readonly CellRow[]) => Promise<ItemView> }
  told?: (values: Record<string, string>, input: Command["input"]) => string[]
  command: (value: string) => Command
  commandFields?: (values: Record<string, string>, attempt: string) => Command | Promise<Command>
  supply?: (values: Record<string, string>, attempt: string) => Promise<Record<string, string>>
  review?: (values: Record<string, string>) => { checked: WorkFormAnswer[]; filled: FilledValue[] }
  limit?: (code: string, values: Record<string, string>, input: Command["input"]) => FoundLimit | undefined
  fixes?: (code: string, values: Record<string, string>, input: Command["input"]) => string[]
  changes?: (input: Command["input"]) => { changes: ChangeText[]; calculated: string[] }
}

export type Tone = "amber" | "emerald" | "indigo" | "rose" | "neutral"
export type FactSource = { how: "same" | "minus"; fields: readonly string[] }
export type Fact = { id?: string; label: string; value: string; reading?: string; from?: FactSource; technical?: boolean }
export type WorkHighlight = { id: string; label: string; value: string; tone?: Tone; money?: boolean }
export type WorkEvent = { label: string; value: string; amount?: string; by?: string; at?: string }
export type WorkProgress = { id: string; label: string; state: "done" | "current" | "upcoming" }

export type Reveal = { label: string; subject?: string; objectType: string; id: string; version: number; property: string }

export type StepStamp = { at: string; time: number; signed: string; holds: string[]; by: string; label: string; state: string; to: string }
export type RecordSteps = { reference: string; revision: number; stages?: Readonly<Record<string, string>>; labels?: Readonly<Record<string, string>>; recorded?: (event: Readonly<Record<string, unknown>>) => Readonly<Record<string, string>> }

export type WorkItem = {
  id: string
  version: number
  title: string
  amount: string
  amountLabel?: string
  worth?: { minor: string; currency: string }
  coded?: boolean
  code?: string
  amountDetailOnly?: boolean
  status: string
  tone: Tone
  owner: string
  reason: string
  waiting?: string
  waitingWhy?: string
  later?: string
  attention: boolean
  intake?: { action: string; label: string }
  contributions: Record<string, string>
  facts: Fact[]
  highlights?: WorkHighlight[]
  progress?: WorkProgress[]
  reveals?: Reveal[]
  groups?: RecordGroup[]
  lifecycle?: RecordLifecycle
  lane?: string
  aside?: string
  open?: number
  when?: RecordDates
  apart?: string
  icon?: string
  initials?: string
  face?: string
  moves?: RecordTransition[]
  related?: RelatedGroup[]
  activity?: string
  amountField?: string
  stateField?: string
  steps?: RecordSteps
  stamps?: StepStamp[]
  guarded?: boolean
  fieldNames?: Readonly<Record<string, string>>
  layers?: (history?: readonly HistoryRow[]) => Promise<DetailLayers>
  history: WorkEvent[]
  offers: Offer[]
}

const emptyWords = { attention: "Nothing needs your attention here.", first: "Nothing here yet.", none: "No records yet. They appear here when someone adds them." } as const

export function emptyList(held: boolean, addable: boolean) {
  const emptyCode: keyof typeof emptyWords = held ? "attention" : addable ? "first" : "none"
  return { emptyCode, empty: emptyWords[emptyCode] }
}

export type DateChange = { step: string; startKey: string; endKey: string; available: boolean; reason: string }
export type RecordDates = { start: string; end: string; change: DateChange | null }
export type DayWindow = { from: string; to: string }

export type WorkList = {
  records?: CellRow[]
  rows: WorkItem[]
  metrics: (Fact & { id: string })[]
  quiet?: (Fact & { id: string })[]
  uses?: Readonly<Record<"rows" | "status" | "amount" | "attention" | "search", readonly string[]>>
  empty: string
  emptyCode?: "attention" | "first" | "none"
  importHint?: string
  table?: { columns: TableColumn[]; rows: TableRow[] }
  shape?: Cardinality
  lanes?: RecordState[]
  offers: Offer[]
}

export const metricOf = (list: WorkList, id: string) => list.metrics.find(metric => metric.id === id) ?? list.quiet?.find(metric => metric.id === id)

export type ImportRow = { recordCheck?: "denied" | "conflict" | "duplicate" | "existing" | "rule"; sourceVersion?: number; detail?: string; afterOrder?: string; line: string; label: string; status: string; reason: string; receipt?: string; command?: Command }
export type ImportState = "ready" | "recorded" | "held" | "unconfirmed" | "unchanged"

export function importState(status: string): ImportState {
  return status === "Ready" ? "ready" : status === "Recorded" ? "recorded" : status === "Unconfirmed" ? "unconfirmed"
    : status === "Unchanged" ? "unchanged" : "held"
}

export type RefusalStatus = "refused" | "denied" | "stale" | "invalid"

export type WorkAdapter = {
  id: string
  namespace: string
  roles: readonly string[]
  actions: readonly string[]
  reads?: readonly string[]
  stepNames?: readonly { id: string; label: string; done?: string }[]
  origins?: { readonly imports?: readonly string[]; readonly setup?: readonly string[] }
  planImport?: (context: WorkContext, source: string, sample: boolean) => Promise<ImportRow[]>
  priced?: boolean
  refusalMessage?: (code: string, language?: string) => string | undefined | Promise<string | undefined>
  refusalStatus?: (code: string) => RefusalStatus | undefined
  detailed?: boolean
  load: (context: WorkContext) => Promise<WorkList>
  bind?: (command: Command, scope: "record" | "setup" | "import") => import("./work-pages.ts").WorkBinding
}
