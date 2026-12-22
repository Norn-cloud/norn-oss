import { identityChoice, identityIcons, identityTones, typeIdentities, type IdentityChoice, type TypeIdentity } from "../exact/identity.ts"
import type { Blueprint } from "../exact/studio-schema.ts"
import { choice, fieldValue, type Form } from "./studio-form.ts"
import type { Values } from "./studio-form.ts"

const mainTypes: Record<string, string> = { receivables: "receivables.Receivable", "cash-count": "treasury.CashCount" }
const toneNames = { blue: "Blue", sky: "Sky blue", petrol: "Petrol", violet: "Violet", plum: "Plum", clay: "Clay", slate: "Slate" }

export function projectIdentities(project: Blueprint, plain?: string): ReadonlyMap<string, TypeIdentity> {
  const types = [
    ...(project.domains ?? []).flatMap(domain => domain.objects.map(object => ({ type: domain.namespace + "." + object.name, label: object.title || object.name, identity: object.identity }))),
    ...project.objects.map(object => ({ type: object.source, label: mainTypes[object.kind] ?? object.name, identity: object.identity })),
  ]
  return typeIdentities(types.map(item => item.type === plain ? { type: item.type, label: item.label } : item))
}

export function identityFields(f: Form, project: Blueprint, type: string) {
  const usual = projectIdentities(project, type).get(type)!
  const chosen = [...(project.domains ?? []).flatMap(domain => domain.objects.map(object => [domain.namespace + "." + object.name, object.identity] as const)),
    ...project.objects.map(object => [object.source, object.identity] as const)].find(([id]) => id === type)?.[1]
  f.panel.terms.push({ id: usual.icon + "/" + usual.tone, kind: "identity", flag: false },
    ...identityIcons.map(icon => ({ id: icon.words, kind: "icon/" + icon.id, flag: false })))
  f.select("identityIcon", "Icon", [choice("", "Automatic"), ...identityIcons.map(icon => choice(icon.id, icon.label))], chosen?.icon ?? "",
    "The same icon marks this object in lists, records, charts and graphs.")
  f.select("identityTone", "Colour", [choice("", "Automatic"), ...identityTones.map(tone => choice(tone, toneNames[tone]))], chosen?.tone ?? "",
    "Red, amber and green are kept for status.")
  return (holder: { identity?: IdentityChoice | undefined }, values: Values) => {
    const icon = fieldValue(values, "identityIcon"), tone = fieldValue(values, "identityTone")
    const next = { ...icon ? { icon } : {}, ...tone ? { tone } : {} }
    identityChoice(next)
    if (icon || tone) holder.identity = next
    else delete holder.identity
  }
}
