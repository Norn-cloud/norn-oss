import { useQueries, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { Rows3, ShieldAlert, ShieldCheck } from "lucide-react"
import { PageHeader } from "@/components/panel"
import { LoadState, WorkspaceUndecided } from "@/components/load-state"
import { KpiTile, StatStrip } from "@/components/system/kpi-tile"
import { ListRow, RowList } from "@/components/system/list-row"
import { EmptyState, Panel, Well } from "@/components/system/panel"
import { StatusDot } from "@/components/system/status-dot"
import type { Concept } from "./lib/catalog.ts"
import { NotServed, cellRead, retryWorkspace } from "./lib/live-transport.ts"
import { useCatalog } from "./lib/use-catalog.ts"
import { useWorkspace, type DecidedScope } from "./lib/workspace.tsx"

export interface Quarantined {
  readonly objectType: string
  readonly items: readonly { readonly id: string; readonly openFindings: number }[]
  readonly approximate: boolean
  readonly scanLimit: number
}

export function DataLabPage() {
  const queries = useQueryClient()
  const { read, catalog } = useCatalog()
  const workspace = useWorkspace()
  return (
    <div className="space-y-6">
      <PageHeader title="Data lab" description="What the cell holds back and why: every record in quarantine across the model, each one click from its findings, its corrections and its history as known at any commit." />
      <LoadState status={read.status} data={catalog} error={read.error} isFetching={read.isFetching}
        onRetry={() => void retryWorkspace(queries).then((ok) => { if (ok) void read.refetch({ cancelRefetch: false }) })}
        skeleton="cards" loadingLabel="Reading the model">
        {(model) => {
          if (workspace.kind === "deciding" || workspace.kind === "unavailable") return <WorkspaceUndecided workspace={workspace} skeleton="cards" loadingLabel="Reading the workspace" />
          if (workspace.kind !== "live") return <Panel icon={ShieldAlert} label="Quarantine"><Well><EmptyState icon={ShieldAlert} title="No live cell">A recording keeps no quarantine. Connect a cell to see what it holds back.</EmptyState></Well></Panel>
          return <Lab types={model.concepts.filter(({ definition }) => definition === "object type")} scope={workspace.scope} />
        }}
      </LoadState>
    </div>
  )
}

export type QuarantineState =
  | { readonly kind: "pending" }
  | { readonly kind: "not-served" }
  | { readonly kind: "not-read"; readonly message: string }
  | { readonly kind: "read"; readonly document: Quarantined }

export function quarantineState(read: { readonly isPending: boolean; readonly isError: boolean; readonly error: Error | null; readonly data?: { readonly document: Quarantined } } | undefined): QuarantineState {
  if (read === undefined || read.isPending) return { kind: "pending" }
  if (read.error instanceof NotServed) return { kind: "not-served" }
  if (read.isError || read.data === undefined) return { kind: "not-read", message: read.error?.message ?? "The cell did not answer." }
  return { kind: "read", document: read.data.document }
}

function Lab({ types, scope }: { readonly types: readonly Concept[]; readonly scope: DecidedScope }) {
  const reads = useQueries({
    queries: types.map(({ name }) => ({
      queryKey: ["quarantined", name, scope.orgId, scope.environmentId],
      queryFn: () => cellRead<Quarantined>(`/v1/objects/${encodeURIComponent(name)}:quarantined`, "Quarantined records are", {}, undefined, scope),
      retry: false,
    })),
  })
  const states = types.map((concept, index) => ({ concept, ...quarantineState(reads[index]) }))
  const pending = states.some(({ kind }) => kind === "pending")
  const notServed = states.length > 0 && states.every(({ kind }) => kind === "not-served")
  const unchecked = states.filter(({ kind }) => kind === "not-served" || kind === "not-read")
  const held = states.flatMap((state) => state.kind === "read" ? state.document.items.map((item) => ({ concept: state.concept, ...item })) : [])
  const bounded = states.some((state) => state.kind === "read" && state.document.approximate)
  const partial = bounded || unchecked.length > 0
  const atLeast = (n: number) => `${partial ? "At least " : ""}${n.toLocaleString("en")}`
  const typesHolding = new Set(held.map(({ concept }) => concept.name)).size
  const open = held.reduce((sum, { openFindings }) => sum + openFindings, 0)
  const checked = states.filter(({ kind }) => kind === "read").length
  return (
    <>
      <StatStrip>
        <KpiTile icon={ShieldAlert} label="Held back" value={pending ? "—" : atLeast(held.length)} unit={held.length === 1 ? "record" : "records"} sub={pending ? "Reading…" : `across ${typesHolding} of ${types.length} types`} />
        <KpiTile icon={Rows3} label="Open findings" value={pending ? "—" : atLeast(open)} sub={pending ? "Reading…" : "on the records held back"} />
        <KpiTile icon={ShieldCheck} label="Types checked" value={pending ? "—" : checked.toLocaleString("en")} unit={`of ${types.length}`} sub={unchecked.length > 0 ? `${unchecked.length} not checked: ${unchecked.slice(0, 3).map(({ concept }) => concept.title).join(", ")}${unchecked.length > 3 ? "…" : ""}` : pending ? "Reading…" : "every type's quarantine was read"} />
      </StatStrip>
      <div className="grid gap-4 lg:grid-cols-[1.4fr_1fr]">
        <Panel icon={ShieldAlert} label="In quarantine" action={pending ? "Reading…" : atLeast(held.length)}>
          <Well>
            {held.length === 0
              ? <EmptyState icon={ShieldCheck} title={pending ? "Reading the quarantine" : unchecked.length > 0 ? `None found in the ${checked} types read` : bounded ? "None found within the scan bound" : "Nothing held back"}>
                  {pending ? "The cell is listing what it holds back." : unchecked.length > 0 ? `${unchecked.length} ${unchecked.length === 1 ? "type was" : "types were"} not checked (see By type), so records there may still be held back.` : bounded ? "Some types were scanned only in part, so records past the bound may still be held back." : "The cell holds no record back in any type you may read."}
                </EmptyState>
              : <RowList aria-label="Records in quarantine">{held.map(({ concept, id, openFindings }) => (
                <li key={`${concept.name}/${id}`}>
                  <ListRow title={<bdi>{id}</bdi>} code={concept.title}
                    end={<StatusDot tone={openFindings > 0 ? "bad" : "held"}>{openFindings > 0 ? `${openFindings} open ${openFindings === 1 ? "finding" : "findings"}` : "Held back"}</StatusDot>}
                    render={<Link to="/sources/$concept/$" params={{ concept: concept.name, _splat: id }} />} />
                </li>
              ))}</RowList>}
          </Well>
        </Panel>
        <Panel icon={Rows3} label="By type">
          <Well>
            <RowList aria-label="Quarantine by type">{states.map((state) => {
              const count = state.kind === "read" ? state.document.items.length : 0
              const approximate = state.kind === "read" && state.document.approximate
              return (
                <li key={state.concept.name}>
                  <ListRow title={state.concept.title} titleLang={state.concept.titleLang}
                    end={state.kind === "pending" ? <StatusDot tone="quiet">Reading</StatusDot>
                      : state.kind === "not-served" ? <StatusDot tone="quiet">Not checked: not served</StatusDot>
                      : state.kind === "not-read" ? <StatusDot tone="bad">Not checked: refused or failed</StatusDot>
                      : count > 0 ? <StatusDot tone="held">{`${approximate ? "≥ " : ""}${count} held back`}</StatusDot>
                      : <StatusDot tone="live">{approximate ? "None within the bound" : "Nothing held back"}</StatusDot>}
                    render={<Link to="/objects/$type" params={{ type: state.concept.name }} search={{ population: "held_back" }} />} />
                </li>
              )
            })}</RowList>
          </Well>
        </Panel>
      </div>
    </>
  )
}
