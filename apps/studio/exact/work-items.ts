export type CellRow = {
  id: string
  version: number
  values: Record<string, unknown>
  state: string
}

export type WorkContext = {
  actor: string
  roles: readonly string[]
  practice: boolean
  read: (objectType: string) => Promise<CellRow[]>
}

export type Command = {
  action: string
  ids: Record<string, string>
  input: Record<string, string | number | boolean>
}

export type Offer = {
  id: string
  label: string
  consequence: string
  field?: string
  command: (value: string) => Command
}

export type Fact = { label: string; value: string }

export type WorkItem = {
  id: string
  version: number
  title: string
  amount: string
  status: string
  tone: "amber" | "emerald" | "indigo" | "rose" | "neutral"
  owner: string
  reason: string
  attention: boolean
  facts: Fact[]
  history: Fact[]
  offers: Offer[]
}

export type WorkList = {
  rows: WorkItem[]
  metrics: Fact[]
  empty: string
  offers: Offer[]
}

export type WorkAdapter = {
  id: string
  namespace: string
  roles: readonly string[]
  actions: readonly string[]
  load: (context: WorkContext) => Promise<WorkList>
}
