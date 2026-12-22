import { appIdentities, identityChoice, identityIcons, identityTones, typeIdentities, type IdentityChoice, type TypeIdentity } from "../exact/identity.ts"
import { behaviorText } from "../exact/behavior-locale.ts"
import { objectType } from "../exact/blueprint.ts"
import type { Blueprint } from "../exact/studio-schema.ts"
import { choice, fieldValue, type Form } from "./studio-form.ts"
import type { Values } from "./studio-form.ts"

const toneNames = { blue: "Blue", sky: "Sky blue", petrol: "Petrol", violet: "Violet", plum: "Plum", clay: "Clay", slate: "Slate" }
const iconHint = "The same icon marks this object in lists, records, charts and graphs.", toneHint = "Red, amber and green are kept for status."
export const identityWords = [...new Set(["Icon", "Colour", iconHint, toneHint, ...Object.values(toneNames), ...identityIcons.map(icon => icon.label)])]

type Holder = { identity?: IdentityChoice | undefined }
type ProjectType = { type: string; label: string; group?: string; holder: Holder }

function projectTypes(project: Blueprint): ProjectType[] {
  return [
    ...(project.domains ?? []).flatMap(domain => domain.objects.map(object => ({ type: domain.namespace + "." + object.name, label: object.title || object.name, holder: object }))),
    ...project.objects.map(object => ({ type: objectType(object), label: object.name, group: "", holder: object })),
  ]
}

const resolve = (types: readonly ProjectType[], look: (item: ProjectType) => IdentityChoice | undefined) =>
  typeIdentities(types.map(({ holder, ...item }) => ({ ...item, identity: look({ ...item, holder }) })))

export const projectIdentities = (project: Blueprint): ReadonlyMap<string, TypeIdentity> => resolve(projectTypes(project), item => item.holder.identity)

export function keepLooks(before: Blueprint, project: Blueprint) {
  const looks = projectIdentities(before)
  const choices = new Map(projectTypes(before).map(({ type, holder }) => [type, holder.identity]))
  const full = (look: IdentityChoice | undefined) => !!look?.icon && !!look.tone
  const same = (a: IdentityChoice | undefined, b: IdentityChoice | undefined) => a?.icon === b?.icon && a?.tone === b?.tone
  const types = projectTypes(project)
  const keep = ({ holder }: ProjectType, look: TypeIdentity) => { if (!full(holder.identity)) holder.identity = { icon: look.icon, tone: look.tone } }
  for (const item of types) {
    const earlier = looks.get(item.type)
    if (earlier && same(choices.get(item.type), item.holder.identity)) keep(item, earlier)
  }
  const fresh = resolve(types, item => item.holder.identity)
  for (const item of types) keep(item, fresh.get(item.type)!)
}

export function rowLooks(f: { panel: Pick<Form["panel"], "terms"> }, project: Blueprint) {
  const looks = projectIdentities(project)
  const row = (id: string, look: TypeIdentity | undefined) => { if (look) f.panel.terms.push({ id: look.icon + "/" + look.tone, kind: "look/" + id, flag: false }) }
  for (const domain of project.domains ?? []) for (const object of domain.objects) row(domain.namespace + "/object/" + object.name, looks.get(domain.namespace + "." + object.name))
  for (const object of project.objects) for (const id of ["+app/", "object/"]) row(id + object.source, looks.get(objectType(object)))
  const types = new Map(project.objects.map(object => [object.source, objectType(object)]))
  for (const [id, look] of appIdentities(project.apps.map(app => ({ id: app.id, type: types.get(app.source) ?? "", label: app.title })), looks)) row(id, look)
}

export function identityFields(f: Form, project: Blueprint, type: string) {
  const types = projectTypes(project), now = projectIdentities(project)
  const usual = resolve(types, item => item.type === type ? undefined : now.get(item.type)).get(type)!
  const chosen = types.find(item => item.type === type)?.holder.identity
  f.panel.terms.push({ id: usual.icon + "/" + usual.tone, kind: "identity", flag: false },
    ...identityIcons.map(icon => ({ id: icon.words, kind: "icon/" + icon.id, flag: false })),
    ...identityWords.map(word => ({ id: behaviorText(word, "ar"), kind: "ar/" + word, flag: false })))
  f.select("identityIcon", "Icon", [choice("", "Automatic"), ...identityIcons.map(icon => choice(icon.id, icon.label))], chosen?.icon ?? "",
    iconHint)
  f.select("identityTone", "Colour", [choice("", "Automatic"), ...identityTones.map(tone => choice(tone, toneNames[tone]))], chosen?.tone ?? "",
    toneHint)
  return (holder: Holder, values: Values) => {
    const icon = fieldValue(values, "identityIcon"), tone = fieldValue(values, "identityTone")
    const next = { ...icon ? { icon } : {}, ...tone ? { tone } : {} }
    identityChoice(next)
    if (icon || tone) holder.identity = next
    else delete holder.identity
  }
}
