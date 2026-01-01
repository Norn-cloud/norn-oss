import { useQuery } from "@tanstack/react-query"
import { Clock3 } from "lucide-react"
import { useMemo, useState } from "react"
import { AsOfScrubber } from "@/components/system/as-of-scrubber"
import { Panel, Well } from "@/components/system/panel"
import { PropRow, Props } from "@/components/system/props"
import type { Concept } from "../lib/catalog.ts"
import { useStudioScope } from "../lib/definitions.ts"
import { historyQueryKey, historyUnavailable, readHistory, versionValue, type ObjectVersion } from "./review.ts"

const when = (ms: number) => new Date(ms).toLocaleString("en-GB", { day: "numeric", month: "short", year: "numeric", hour: "2-digit", minute: "2-digit", timeZone: "UTC" }) + " UTC"

export interface ListedVersion { readonly version: ObjectVersion; readonly index: number }

export function resolveAsOf(versions: readonly ListedVersion[], asOf: number | null): { readonly chosen: ListedVersion; readonly latest: boolean; readonly dropped: number | null } | null {
  const last = versions.at(-1)
  if (last === undefined) return null
  if (asOf === null) return { chosen: last, latest: true, dropped: null }
  const found = versions.find(({ version }) => version.commit === asOf)
  return found === undefined ? { chosen: last, latest: true, dropped: asOf } : { chosen: found, latest: found === last, dropped: null }
}

export function TimeTravel({ concept, id }: { readonly concept: Concept; readonly id: string }) {
  const scope = useStudioScope()
  const boundScope = scope.data ?? null
  const read = useQuery({ queryKey: historyQueryKey(concept.name, id, boundScope), queryFn: () => readHistory(concept.name, id, boundScope), enabled: scope.isSuccess, retry: false })
  const [asOf, setAsOf] = useState<number | null>(null)
  const history = read.data
  const versions = useMemo(() => (history?.document.versions ?? []).map((version, index) => ({ version, index })).sort((a, b) => a.version.commit - b.version.commit), [history])
  if (read.isPending) return <Panel icon={Clock3} label="Time travel"><Well className="p-3 text-meta text-muted-foreground">Reading the versions…</Well></Panel>
  if (read.isError || history === undefined) return <Panel icon={Clock3} label="Time travel"><Well className="p-3 text-meta text-muted-foreground">{historyUnavailable(read.error)}</Well></Panel>
  if (versions.length < 2) return null
  const resolved = resolveAsOf(versions, asOf)!
  const { chosen } = resolved
  const values = chosen.version.values
  return (
    <Panel icon={Clock3} label="Time travel" action={history.document.truncated ? "The newest versions the cell lists" : `${versions.length} versions`}>
      <Well>
        <AsOfScrubber
          label="As known after"
          stops={versions.map(({ version }) => ({ value: version.commit, label: `commit ${version.commit} · version ${version.version}` }))}
          value={resolved.latest ? null : chosen.version.commit}
          onChange={setAsOf}
          describe={<>Version <bdi className="tabular-nums">{chosen.version.version}</bdi>, written by commit <bdi className="tabular-nums">{chosen.version.commit}</bdi> at {when(chosen.version.logicalTime)}, as the cell stores it.</>}
        />
        {resolved.dropped !== null && <p role="status" data-slot="as-of-dropped" className="border-t border-line px-3.5 py-2 text-meta text-muted-foreground">Commit <bdi className="tabular-nums">{resolved.dropped}</bdi> is no longer among the versions the cell lists, so this shows the latest.</p>}
        <div className="border-t border-line p-1.5" data-slot="version-values" data-version={chosen.version.version}>
          {values === null || values === undefined
            ? <p className="px-2.5 py-2.5 text-body text-muted-foreground">This version is a tombstone: the cell stores no values for it.</p>
            : <Props>
                {concept.fields.filter((field) => Object.hasOwn(values, field.id)).map((field) => (
                  <PropRow key={field.id} label={field.label ?? field.id.replaceAll("_", " ")} mono><bdi>{versionValue(history, chosen.index, field.id)}</bdi></PropRow>
                ))}
              </Props>}
        </div>
      </Well>
    </Panel>
  )
}
