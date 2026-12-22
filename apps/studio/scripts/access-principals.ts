import type { Blueprint } from "../exact/blueprint.ts"
import type { Principal } from "../exact/access-relation.ts"
import { companyGrants } from "./studio-ontology.ts"

export function principalsOf(project: Blueprint): Principal[] {
  const roles = new Map<string, Set<string>>()
  for (const { user, duty } of companyGrants(project)) roles.set(user, (roles.get(user) ?? new Set()).add(duty))
  return [...roles].map(([id, held]) => ({ id, roles: [...held].sort() }))
}
