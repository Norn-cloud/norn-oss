import * as Schema from "effect/Schema"

type Artifacts = readonly { payload: unknown }[]
export type WideRead = { role: string; type: string; fields: string[]; limited: string[] }

const Rule = Schema.Struct({
  actions:Schema.Array(Schema.String),resourceType:Schema.String,
  allOf:Schema.optional(Schema.Array(Schema.Struct({
    role:Schema.optional(Schema.Struct({anyOf:Schema.Array(Schema.String)})),
    resource:Schema.optional(Schema.Struct({name:Schema.String})),
    rel:Schema.optional(Schema.Unknown),
  }))),
})
const decode = Schema.decodeUnknownSync(Schema.Struct({
  rules:Schema.optional(Schema.Unknown),
  extensions:Schema.optional(Schema.Struct({"norn.v2/1.0.0":Schema.optional(Schema.Struct({
    access:Schema.optional(Schema.Unknown),
    object:Schema.optional(Schema.Struct({name:Schema.String,extends:Schema.optional(Schema.NullOr(Schema.String))})),
  }))})),
}))
const decodeRules = Schema.decodeUnknownSync(Schema.Array(Rule))
type Rule = typeof Rule.Type

const unique = <T>(items: readonly T[]) => [...new Set(items)]
const holders = (rule: Rule) => unique((rule.allOf ?? []).flatMap(item=>item.role?.anyOf ?? []))
const limits = (rule: Rule) => (rule.allOf ?? []).some(item=>item.resource || item.rel)

export function wideReads(artifacts: Artifacts): WideRead[] {
  const payloads = artifacts.map(artifact=>decode(artifact.payload))
  const parents = new Map<string,string>()
  for (const {extensions} of payloads) {
    const object = extensions?.["norn.v2/1.0.0"]?.object
    if (object?.extends) parents.set(object.name,object.extends)
  }
  const within = (type: string,ancestor: string) => {
    const seen = new Set<string>()
    for (let at: string | undefined = type; at && !seen.has(at); at = parents.get(at)) {
      if (at===ancestor) return true
      seen.add(at)
    }
    return false
  }
  const reads = payloads.filter(item=>item.extensions?.["norn.v2/1.0.0"]?.access).flatMap(item=>decodeRules(item.rules ?? []))
    .filter(rule=>rule.actions.some(action=>action==="norn.read" || action==="norn.read.slice"))
  const limited = reads.filter(limits)
  const found = new Map<string,WideRead>()
  for (const rule of reads) {
    if (limits(rule) || !rule.actions.includes("norn.read")) continue
    const terms = rule.allOf ?? []
    if (terms.some(item=>!item.role)) continue
    const types = unique(limited.flatMap(limit=>within(rule.resourceType,limit.resourceType) ? [rule.resourceType]
      : within(limit.resourceType,rule.resourceType) ? [limit.resourceType] : []))
    for (const type of types) {
      const others = limited.filter(limit=>within(rule.resourceType,limit.resourceType) ? type===rule.resourceType : type===limit.resourceType && within(type,rule.resourceType))
      for (const role of holders(rule)) if (terms.every(item=>item.role!.anyOf.includes(role))) found.set(role+"\n"+type,{role,type,
        fields:unique(others.flatMap(limit=>(limit.allOf ?? []).flatMap(item=>item.resource ? [item.resource.name] : []))),
        limited:unique(others.flatMap(holders)).filter(item=>item!==role)})
    }
  }
  return [...found.values()]
}
