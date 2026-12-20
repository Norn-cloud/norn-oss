import type { ImpactObservation } from "@norn/authoring/client"
import type { ReleaseGroup } from "../exact/studio-view.ts"
import type { DefinitionsPlan, Target } from "./studio-compile.ts"
import type { LiveVersion } from "./studio-project.ts"
import type { captureImpact, dutyChanges } from "./studio-impact.ts"
import { MAX_TEST_ROWS } from "../exact/pipeline.ts"

export function releaseGroup(label:string,lines:string[],tone:ReleaseGroup["tone"]="normal"):ReleaseGroup {
  return {label,tone,rows:lines.map((text,index)=>({id:String(index),label:text}))}
}

const display=(value:string|boolean|number|undefined)=>{
  if (value===undefined) return "absent"
  const text=JSON.stringify(value).replace(/[\u202a-\u202e\u2066-\u2069]/g,"")
  return text.length>120 ? text.slice(0,116)+"… [shortened]" : text
}
const field=(row:ImpactObservation|undefined,name:string)=>display(row && "values" in row ? row.values[name] : undefined)
const outcome=(row:ImpactObservation|undefined)=>!row ? "no input" : row.outcome+
  ("reason" in row ? " ("+row.reason+")" : "")+" · "+row.inputVersion

export function impactGroups(target:Target,live:LiveVersion,actor:string,plan:DefinitionsPlan,
  capabilities:ReturnType<typeof dutyChanges>,replays:Awaited<ReturnType<typeof captureImpact>>) {
  const sources:string[]=[], records:string[]=[], actions:string[]=[], totals:string[]=[], proposals:string[]=[]
  const limits=[
    "Publishing changes definitions and assignments. It does not import these rows or send patches.",
    "Only mapped values and record creation are checked. Removed outputs do not delete stored records. History entries, edits, later steps and clock-dependent outcomes are unknown.",
    "A patch compares declared outputs. No provider was queried. Remote values, removals, acceptance and downstream effects are unknown.",
  ]
  if (!replays.length) limits.push("No comparable mapping inputs for this change. Row and action impact is unknown.")
  for (const {app,source,evidence} of replays) {
    const label=app+" · "+source
    if (evidence.coverage==="unavailable") {
      sources.push(label+" · Unavailable. The input, access or isolated check could not be established.")
      continue
    }
    const kind=evidence.origin==="declared" ? "Declared example, no authenticated source" : "Authenticated cell facts, provider origin unconfirmed"
    sources.push([label,kind,evidence.coverage==="partial" ? "Partial comparison" : "Compared",evidence.version].join(" · "))
    const counts=["added","updated","removed","conflict"].map(change=>{
      const count=evidence.rows.filter(row=>row.change===change).length
      return count+" "+(change==="conflict" ? "key conflict"+(count===1 ? "" : "s") : change)
    })
    records.push(label+" · "+counts.join(" · "))
    for (const row of evidence.rows) {
      const key=app+" / "+row.key
      if (row.change==="conflict") records.push(key+" · Key collision. Excluded from totals and proposals.")
      else if (row.change!=="unchanged") {
        const changes=row.fields.map(name=>name+" "+field(row.current,name)+" → "+field(row.candidate,name))
        records.push(key+" · "+row.change+" · "+changes.join(", "))
      }
      const action=row.candidate?.action ?? row.current?.action
      actions.push(key+" · "+action+" · "+outcome(row.current)+" → "+outcome(row.candidate))
      if (row.proposed) {
        const {destination,updateMask,patch}=row.proposed
        proposals.push(label+" · PATCH "+destination+" · updateMask="+updateMask.join(",")+" · "+
          updateMask.map(name=>name+" "+display(patch[name])).join(", "))
      }
    }
    for (const item of evidence.totals)
      totals.push(label+" · "+(item.field || "Records")+" · "+item.current+" → "+item.candidate+" (Δ "+item.difference+")")
    if (evidence.coverage==="partial") limits.push(label+" · Totals cover comparable keys and integer fields only.")
  }
  if (replays.some(run=>run.evidence.coverage==="unavailable"))
    limits.push("Unavailable inputs have no counts or differences. Each run needs a complete, readable selection of up to "+MAX_TEST_ROWS+" rows.")
  if (!proposals.length) proposals.push("No patch could be inferred from the compared inputs. Undeclared destinations remain unknown.")
  return [
    releaseGroup("Review scope",[target.id+" / "+target.environmentId+" · "+actor+" · release "+live.revision+
      " · definitions and policy v"+plan.baseVersion+" → v"+plan.nextVersion,
      plan.impactSnapshot ? "Cell snapshot and logical clock · "+plan.impactSnapshot : "Exploratory comparison. No review snapshot available for publication."]),
    releaseGroup("Replay inputs",sources),
    releaseGroup("If run again",records),
    releaseGroup("Replay totals",totals),
    releaseGroup("Creation checks",actions),
    releaseGroup("Roles gaining capabilities",capabilities.filter(c=>c.change==="gained").map(c=>c.role+" · "+c.capability),"grant"),
    releaseGroup("Roles losing capabilities",capabilities.filter(c=>c.change==="lost").map(c=>c.role+" · "+c.capability),"remove"),
    releaseGroup("Outbound proposals",proposals),
    releaseGroup("Coverage limits",limits),
    releaseGroup("Definitions",[
      ...(plan.unchanged ? ["The installed definitions are unchanged."] : []),
      ...plan.added.map(def=>"Add "+def.artifactId),...plan.changed.map(def=>"Replace "+def.artifactId),
    ]),
  ].filter(group=>group.rows.length)
}
