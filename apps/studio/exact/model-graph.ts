import type { Blueprint, DraftDomain, DraftLink, DraftObject } from "./studio-schema.ts"
import { fact, link, pill, type GraphCard, type GraphInput, type GraphLink } from "./graph.ts"
import { stageLabel } from "./record-model.ts"
import { objectType } from "./blueprint.ts"
import { typeMark, type TypeIdentity } from "./identity.ts"

const most = 6
export const plainName = (name: string) => stageLabel(name.split(".").at(-1)!.replace(/([a-z\d])([A-Z])/g, (_, before: string, after: string) => before + "_" + after.toLowerCase()))
export const objectTitle = (object: Pick<DraftObject, "name" | "title">) => object.title || plainName(object.name)
export const domainTitle = (domain: DraftDomain) => domain.name && domain.name !== domain.namespace ? domain.name : plainName(domain.namespace)
const amounts: Record<DraftLink["cardinality"], string> = { one: "One", optional: "Optional", many: "Many", oneOrMore: "One or more" }

export function modelGraph(project: Pick<Blueprint, "domains" | "objects" | "apps">, looks: ReadonlyMap<string, TypeIdentity>): GraphInput {
  const look = (type: string) => { const found = looks.get(type); return found ? [typeMark(found)] : [] }
  const domains = project.domains ?? [], cards: GraphCard[] = [], links: GraphLink[] = []
  const known = new Map(domains.flatMap(domain => domain.objects.map(object => [domain.namespace + "." + object.name, `${domain.namespace}/object/${object.name}`] as const)))
  const reach = (domain: DraftDomain, target: string) => known.get(target) ?? known.get(domain.namespace + "." + target)
  for (const domain of domains) for (const object of domain.objects) {
    const id = `${domain.namespace}/object/${object.name}`
    const outside = object.links.flatMap((item, index) => reach(domain, item.target) ? [] : [fact(plainName(item.name), plainName(item.target), { press: `${id}/link/${index}` })])
    const facts = [...object.fields.map((field, index) => fact(plainName(field.name), field.type.kind, { press: `${id}/field/${index}` })), ...outside]
    const rest = facts.length - most
    cards.push(pill(id, {
      form: "card", tone: "indigo", look: look(domain.namespace + "." + object.name), title: objectTitle(object), tag: domainTitle(domain), press: id,
      facts: facts.length ? facts.slice(0, most) : [fact("Fields", "None yet", { press: id + "/field/+" })],
      ...(rest > 0 ? { foot: "More fields", footValue: String(rest), footPress: id } : {}),
    }))
    for (const [index, item] of object.links.entries()) {
      const target = reach(domain, item.target)
      if (target) links.push(link(`${id}/link/${index}`, id, target, { label: `${plainName(item.name)} · ${amounts[item.cardinality]}`, press: `${id}/link/${index}` }))
    }
    for (const [index, item] of object.ownedRows.entries()) {
      const target = reach(domain, item.of)
      if (target) links.push(link(`${id}/owned/${index}`, id, target, { label: `${plainName(item.name)} · Owned`, press: `${id}/owned/${index}` }))
    }
    const parent = object.extends && reach(domain, object.extends)
    if (parent) links.push(link(id + "/extends", id, parent, { label: "Builds on", dashed: true, press: id }))
  }
  for (const object of project.objects) {
    const fields = object.model.fields, rest = fields.length - most
    cards.push(pill("+app/" + object.source, {
      form: "card", tone: "sky", look: look(objectType(object)), title: object.name, tag: "App object", press: "+app/" + object.source, facts: fields.slice(0, most).map(field => fact(field.label, field.kind)),
      ...(rest > 0 ? { foot: "More fields", footValue: String(rest), footPress: "+app/" + object.source } : {}),
    }))
  }
  for (const app of project.apps) {
    const source = app.feed && project.apps.find(item => item.id === app.feed!.app)?.source
    if (source && source !== app.source) links.push(link(`feed/${app.id}`, "+app/" + source, "+app/" + app.source, { label: "Fills records", dashed: true, press: "+app/" + app.source }))
  }
  return { cards, links, forks: [] }
}
