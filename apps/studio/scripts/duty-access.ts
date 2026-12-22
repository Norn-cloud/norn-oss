import type { Blueprint } from "../exact/studio-schema.ts"
import { settled, type AccessRelation, type Grant } from "../exact/access-relation.ts"
import { relationText } from "../exact/security-model.ts"
import { draftRelation } from "./studio-compile.ts"

const unique = (values: readonly string[]) => [...new Set(values)]

export function dutyAccess(dir: string, project: Blueprint) {
  let relation: AccessRelation | undefined
  try { relation = draftRelation(dir, project) } catch { relation = undefined }
  const words = relation && relationText(project, relation)
  const grants = relation && settled(relation)
  const held = (duty: string, keep: (grant: Grant) => boolean = () => true) => grants?.filter(grant => grant.role === duty && keep(grant)) ?? []
  const areas = (duty: string) => unique(held(duty).map(grant => words!.area(grant.namespace)))
  const reach = (duty: string) => !relation ? "access unknown until the draft compiles" : areas(duty).join(", ") || "no access"
  const label = (duty: string) => [project.duties.find(item => item.id === duty)?.label ?? duty, duty, reach(duty)].join(" · ")
  const abilities = (duty: string, namespace?: string) => !relation ? ["Access unknown until the draft compiles"]
    : unique(held(duty, grant => namespace === undefined || grant.namespace === namespace).map(grant => {
      const apart = grant.capability === "run" && relation.constraints.some(item => item.kind === "guard" && item.target === grant.target && item.label.endsWith(".independent_step"))
      const text = words!.phrase({ capability: grant.capability, target: grant.target, conditions: grant.conditions }).replace(/^can /, "") +
        (apart ? ", never on a record they created or last edited" : "")
      return text[0]!.toUpperCase() + text.slice(1)
    }))
  return { known: !!relation, areas, reach, label, abilities }
}
