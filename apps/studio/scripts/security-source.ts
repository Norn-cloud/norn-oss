import type { Blueprint } from "../exact/blueprint.ts"
import type { DraftDomain } from "../exact/studio-schema.ts"
import { checkSecurity, securityCatalogs, type Security, type SecurityCatalog, type Separation } from "../exact/security-model.ts"

const quote = (value: string) => JSON.stringify(value)
const binding = (action: string) => action.replace(".", "__")
const list = (values: readonly string[]) => "[" + values.map(quote).join(", ") + "]"

export type SecurityLowering = {
  fieldType: (namespace: string, object: string, field: string, type: string) => string
  actionMembers: (action: string) => string
  grants: (namespace: string) => ReadonlyMap<string, readonly string[]>
  policyMembers: (namespace: string, granted: readonly string[]) => string
  statements: (namespace: string, domainRef: string) => string
}

export const noSecurity: SecurityLowering = {
  fieldType: (_namespace, _object, _field, type) => type,
  actionMembers: () => "",
  grants: () => new Map(),
  policyMembers: () => "",
  statements: () => "",
}

function separationMembers(rules: readonly Separation[], catalog: SecurityCatalog | undefined) {
  const makers = rules.flatMap(rule => rule.spec.rule === "makerChecker"
    ? [`{ action: ${quote(rule.action)}, requesterField: ${quote(rule.spec.requesterField)} }`] : [])
  const lifecycle = catalog ? `, lifecycle: ${quote(catalog.lifecycle)}` : ""
  const duties = rules.flatMap(rule => {
    const spec = rule.spec
    if (spec.rule === "independentActor") return [`{ kind: "independentActor", action: ${quote(rule.action)}, actorFields: ${list(spec.actorFields)} }`]
    if (spec.rule === "priorApproval") return [`{ kind: "priorApproval", action: ${quote(rule.action)}, approvalActions: ${list(spec.approvalActions)}${lifecycle} }`]
    if (spec.rule === "emergencyStop") return [`{ kind: "emergencyStop", action: ${quote(rule.action)}${lifecycle} }`]
    return []
  })
  return { makers, duties }
}

export function securityLowering(project: Blueprint): SecurityLowering {
  const security: Security = checkSecurity(project)
  const catalogs = new Map(securityCatalogs(project).map(catalog => [catalog.namespace, catalog]))
  const generated = (item: { namespace: string }) => !!catalogs.get(item.namespace)?.generated
  security.policies = security.policies.filter(generated)
  security.separations = security.separations.filter(generated)
  security.markings = security.markings.filter(generated)
  if (!security.policies.length && !security.separations.length && !security.markings.length) return noSecurity
  const markingOf = (namespace: string, object: string, field: string) => security.markings.find(marking =>
    marking.namespace === namespace && marking.spec.fields.some(item => item.object === object && item.field === field))
  const policiesIn = (namespace: string) => security.policies.filter(policy => policy.namespace === namespace)
  const rulesFor = (namespace: string, actions: ReadonlySet<string>) =>
    security.separations.filter(rule => rule.namespace === namespace && actions.has(rule.action))
  return {
    fieldType(namespace, object, field, type) {
      const marking = markingOf(namespace, object, field)
      return marking ? `T.protected(${quote(marking.marking)}, ${type})` : type
    },
    actionMembers(action) {
      const markings = security.markings.filter(marking => marking.spec.confidentialOutcomes.includes(action)).map(marking => marking.marking)
      return markings.length ? `\n  confidentialOutcome: ${list(markings)},` : ""
    },
    grants(namespace) {
      const granted = new Map<string, string[]>()
      for (const grant of policiesIn(namespace).flatMap(policy => policy.spec.grants))
        if (!grant.when?.length) granted.set(grant.role, [...granted.get(grant.role) ?? [], binding(grant.action)])
      return granted
    },
    policyMembers(namespace, granted) {
      const { makers, duties } = separationMembers(rulesFor(namespace, new Set(granted)), catalogs.get(namespace))
      const rules = policiesIn(namespace).flatMap(policy => policy.spec.grants).filter(grant => grant.when?.length).map(grant =>
        `{ roles: [${quote(grant.role)}], actions: [${binding(grant.action)}], resource: { ${grant.when!.map(condition => `${quote(condition.field)}: ${quote(condition.equals)}`).join(", ")} } }`)
      const abac = [...(makers.length ? [`makerChecker: [${makers.join(", ")}]`] : []), ...(rules.length ? [`rules: [${rules.join(", ")}]`] : [])]
      return [
        ...(abac.length ? [`  abac: { ${abac.join(", ")} },`] : []),
        ...(duties.length ? [`  separationOfDuties: [${duties.join(", ")}],`] : []),
      ].map(line => line + "\n").join("")
    },
    statements(namespace, domainRef) {
      const prefix = namespace + "__"
      return policiesIn(namespace).filter(policy => policy.spec.readers.length || policy.spec.reveal.length || policy.spec.declassify.length).map(policy => {
        const { spec } = policy
        const markings = (entries: readonly { role: string; marking: string }[]) => {
          const byRole = new Map<string, string[]>()
          for (const entry of entries) byRole.set(entry.role, [...byRole.get(entry.role) ?? [], namespace + "." + entry.marking])
          return "{ " + [...byRole].map(([role, ids]) => `${quote(role)}: ${list(ids)}`).join(", ") + " }"
        }
        const members = [
          `  id: ${quote("policy_" + policy.id)},`,
          ...(spec.readers.length ? [`  roles: ${list(spec.readers)},`] : []),
          ...(spec.reveal.length ? [`  reveal: ${markings(spec.reveal)},`] : []),
          ...(spec.declassify.length ? [`  declassify: ${markings(spec.declassify)},`] : []),
        ]
        return `export const ${prefix}policy_${policy.id} = Norn.access(${domainRef}, {\n${members.join("\n")}\n})\n`
      }).join("\n")
    },
  }
}

export function typedSecurity(project: Blueprint, domains: readonly DraftDomain[]) {
  const security = checkSecurity(project)
  const statements: string[] = []
  const prepared = domains.map((domain, index) => {
    const { namespace } = domain
    const label = securityCatalogs(project).find(catalog => catalog.namespace === namespace)?.label ?? namespace
    if (security.separations.some(rule => rule.namespace === namespace))
      throw Error("Separation rules on " + label + " publish once its actions are lowered. Studio refuses to publish them before then.")
    const policies = security.policies.filter(policy => policy.namespace === namespace)
    if (policies.some(policy => policy.spec.grants.length))
      throw Error("Action grants on " + label + " publish once its actions are lowered. Studio refuses to publish them before then.")
    const markings = security.markings.filter(marking => marking.namespace === namespace)
    if (markings.some(marking => marking.spec.confidentialOutcomes.length))
      throw Error("Confidential outcomes on " + label + " publish once its actions are lowered.")
    const objects = domain.objects.map(object => ({ ...object, fields: object.fields.map(field => {
      const marking = markings.find(item => item.spec.fields.some(target => target.object === object.name && target.field === field.name))
      if (!marking) return field
      if (field.marking !== undefined && field.marking !== marking.marking)
        throw Error(namespace + "." + object.name + "." + field.name + " already carries the marking " + field.marking + ".")
      return { ...field, marking: marking.marking }
    }) }))
    for (const policy of policies) {
      const { spec } = policy
      const markingsOf = (entries: readonly { role: string; marking: string }[]) => {
        const byRole = new Map<string, string[]>()
        for (const entry of entries) byRole.set(entry.role, [...byRole.get(entry.role) ?? [], namespace + "." + entry.marking])
        return "{ " + [...byRole].map(([role, ids]) => `${quote(role)}: ${list(ids)}`).join(", ") + " }"
      }
      const members = [
        `  id: ${quote("policy_" + policy.id)},`,
        ...(spec.readers.length ? [`  roles: ${list(spec.readers)},`] : []),
        ...(spec.reveal.length ? [`  reveal: ${markingsOf(spec.reveal)},`] : []),
        ...(spec.declassify.length ? [`  declassify: ${markingsOf(spec.declassify)},`] : []),
      ]
      statements.push(`export const security${index}_${policy.id} = Norn.access(domain${index}, {\n${members.join("\n")}\n})\n`)
    }
    return { ...domain, objects }
  })
  return { domains: prepared, statements: statements.join("\n") }
}
