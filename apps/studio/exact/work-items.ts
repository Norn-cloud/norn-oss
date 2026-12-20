import type { WorkCommand } from "./studio-boundary.ts"
import type { WorkClock } from "./studio-schema.ts"

export function businessDay(timezone:string, now:Date):string {
  const fields = new Intl.DateTimeFormat("en", {
    timeZone:timezone, calendar:"iso8601", numberingSystem:"latn", year:"numeric", month:"2-digit", day:"2-digit",
  }).formatToParts(now)
  return ["year","month","day"].map(type => fields.find(item => item.type === type)!.value).join("-")
}

export function recordInitials(title:string) {
  return title.normalize("NFC").trim().split(/\s+/).flatMap(word => {
    const first = word.match(/\p{L}\p{M}*/u)?.[0]
    const initial = first?.toLocaleUpperCase().match(/^\p{L}\p{M}*/u)?.[0]
    return initial ? [initial] : []
  }).slice(0,2).join("")
}

export async function digest(value: unknown) {
  const bytes = new TextEncoder().encode(JSON.stringify(value))
  const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes))
  return Array.from(hash, byte => byte.toString(16).padStart(2, "0")).join("")
}

export type CellRow = {
  id: string
  version: number
  values: Record<string, unknown>
  state: string
  revealable?: string[]
}

export type WorkContext = {
  actor: string
  roles: readonly string[]
  practice: boolean
  clock?: WorkClock
  assignees?: readonly { id: string; name: string }[]
  read: (objectType: string) => Promise<CellRow[]>
}

export type Command = WorkCommand

export type WorkFormField = {
  key: string
  label: string
  kind: "text" | "int" | "bool" | "date"
  required: boolean
  value: string
}

export type WorkFormAnswer = { key: string; value: string }
export type WorkFormValue = { value: string; answers: WorkFormAnswer[] }

export type Offer = {
  action: string
  id: string
  label: string
  consequence: string
  field?: string
  fields?: WorkFormField[]
  choices?: { id: string; name: string }[]
  optional?: boolean
  recovery?: boolean
  command: (value: string) => Command
  commandFields?: (values: Record<string, string>) => Command
}

export type Fact = { label: string; value: string; reading?: string }
export type WorkHighlight = { id: string; label: string; value: string }
export type WorkProgress = { id: string; label: string; state: "done" | "current" | "upcoming" }

export type Reveal = { label: string; objectType: string; id: string; version: number; property: string }

export type WorkItem = {
  id: string
  version: number
  title: string
  amount: string
  amountLabel?: string
  amountDetailOnly?: boolean
  status: string
  tone: "amber" | "emerald" | "indigo" | "rose" | "neutral"
  owner: string
  reason: string
  attention: boolean
  intake?: { action: string; label: string }
  contributions: Record<string, string>
  facts: Fact[]
  highlights?: WorkHighlight[]
  progress?: WorkProgress[]
  reveals?: Reveal[]
  history: Fact[]
  offers: Offer[]
}

export type WorkList = {
  records?: CellRow[]
  rows: WorkItem[]
  metrics: (Fact & { id: string })[]
  empty: string
  importHint?: string
  offers: Offer[]
}

export type ImportRow = { recordCheck?: "denied" | "conflict" | "duplicate" | "existing" | "rule"; sourceVersion?: number; detail?: string; afterOrder?: string; line: string; label: string; status: string; reason: string; command?: Command }

export type WorkAdapter = {
  id: string
  namespace: string
  roles: readonly string[]
  actions: readonly string[]
  origins?: { readonly imports?: readonly string[]; readonly setup?: readonly string[] }
  planImport?: (context: WorkContext, source: string, sample: boolean) => Promise<ImportRow[]>
  refusalMessage?: (code: string) => string | undefined
  load: (context: WorkContext) => Promise<WorkList>
}
