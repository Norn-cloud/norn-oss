import { decodeStrict, RecordFeedSchema } from "../exact/studio-schema.ts"
import { resolveApps } from "./studio-ontology.ts"
import type { AppDesign, Blueprint, RecordFeed } from "../exact/blueprint.ts"
import { feedColumns } from "../exact/pipeline.ts"
import { rolesOf, type Person } from "./studio-project.ts"
import { objectGrants } from "./studio-permissions.ts"
import { choice, entry, quantity, type Active, type Form, type Values, yesNo } from "./studio-form.ts"

export function checkFeeds(project: Blueprint): void {
  if (!project || !Array.isArray(project.apps)) throw Error("Set up a page list before checking record feeds.")
  const apps = new Map(resolveApps(project).map(app => [app.id,app]))
  for (const target of apps.values()) {
    if (target.feed === undefined) continue
    const path = "apps." + target.id + ".feed"
    if (target.kind !== "records" || !target.pipeline) throw Error(path + " requires a record app with a data pipeline.")
    try { decodeStrict(RecordFeedSchema,target.feed) }
    catch (error) {
      if (error instanceof Error && error.message.includes('["inbox"]')) throw Error(path+".inbox must be a boolean when present.")
      throw Error(path + " contains an unsupported or missing property.")
    }
    if (target.feed.app === target.id) throw Error(path + ".app must name another record app.")
    const source = apps.get(target.feed.app)
    if (!source || source.kind !== "records") throw Error(path + ".app must name an existing record app.")
    if (source.source===target.source) throw Error("These pages already share the same records. Choose a different object for an import.")
    if (target.feed.view !== "" && !(source.views ?? []).some(view => view.key === target.feed!.view))
      throw Error(path + ".view must name a saved source view or be blank.")
    if (target.feed.inbox === true && !target.feed.view)
      throw Error(path + ".inbox requires a saved source view.")
    const columns = feedColumns(target)
    if (target.feed.columns.length !== columns.length)
      throw Error(path + ".columns must map every non-key source column exactly once.")
    const expected = new Set(columns)
    const mapped = new Set<string>()
    for (const [index,mapping] of target.feed.columns.entries()) {
      const itemPath = path + ".columns[" + index + "]"
      if (!expected.has(mapping.column) || mapped.has(mapping.column))
        throw Error(itemPath + ".column must be a distinct target source column.")
      if (mapping.field !== "reference" && !source.model.fields.some(field => field.key === mapping.field))
        throw Error(itemPath + ".field must be reference or an existing source field.")
      mapped.add(mapping.column)
    }
    if (mapped.size !== expected.size) throw Error(path + ".columns must include every target source column.")
  }
}

function eligiblePeople(project: Blueprint, source: AppDesign, target: AppDesign, people: Person[]) {
  const grants = objectGrants(project)
  const canRead = new Set(grants.filter(grant => grant.source === source.source && rolesOf(source).some(role => role.key === grant.role))
    .map(grant => grant.user))
  const canCreate = new Set(grants.filter(grant => grant.source === target.source && target.model.roles.some(role => role.key === grant.role && role.create))
    .map(grant => grant.user))
  const together = people.filter(person => canRead.has(person.id) && canCreate.has(person.id)).map(person => person.name)
  return { readers:canRead.size, creators:canCreate.size, together }
}

function requiredMappings(app: AppDesign) {
  if (app.kind !== "records" || !app.pipeline) return []
  const mapped = new Set(app.pipeline.fields.map(item => item.field))
  return app.model.fields.filter(field => field.required && !mapped.has(field.key)).map(field => field.label)
}

export function feeds(f: Form, {app,project,people,editor}: Active) {
  const sources = resolveApps(project).filter(source => source.source !== app.source && source.kind === "records")
  const existing = app.feed
  const options = sources.map(source => entry(source.id,source.title,source.space + " · " + quantity(source.model.fields.length,"field"),
    existing?.app === source.id ? "Connected" : "Record page"))
  const selected = f.list("Record source","Choose a source and map its fields. A person with access to both pages reviews and confirms each import.","Available pages",
    options.length ? options : [entry("","No other record pages","Create another record page in this workspace")],
    existing?.app ?? sources[0]?.id ?? "")
  if (app.kind !== "records" || !app.pipeline) {
    f.heading("Record source unavailable","Add a data pipeline to a record page before connecting a source.")
    f.note("Finance templates keep their declared intake and actions.")
    return
  }
  if (!sources.length) {
    f.heading("No source page available","Create another record page in this workspace to reuse its records.")
    if (!editor.assign) f.note("Assign permission is required to connect a record source.")
    if (existing && editor.assign) f.action("remove","Disconnect source",() => {
      delete app.feed
      return {message:"Record source disconnected in this draft."}
    },"danger")
    return
  }
  const source = sources.find(item => item.id === selected)
  if (!source) return
  f.heading(existing?.app === source.id ? "Edit record source" : "Connect record source",source.title + " · " + source.space)
  f.note("Source records · " + source.title + " · " + quantity(source.model.fields.length,"field"))
  f.note("The source page’s assigned roles control which records a person can read. The target page’s existing create role controls who can import them.")
  f.select("view","Start with this saved view",[choice("","All readable source records"),...(source.views ?? []).map(view=>choice(view.key,view.label))],
    existing?.app === source.id ? existing.view : "")
  f.note("A saved view narrows the rows offered during import. It does not grant record or field access.")
  f.select("inbox","Add new source records to My work",yesNo,existing?.inbox ? "yes" : "no",
    "Choose a saved view first. My work offers records whose references are missing from this page.")
  const columns = feedColumns(app)
  const mappings = existing?.app === source.id ? new Map(existing.columns.map(mapping=>[mapping.column,mapping.field])) : new Map<string,string>()
  for (const column of columns) {
    const targetField = app.pipeline.fields.find(mapping=>mapping.column===column)?.field
    const initial = mappings.get(column) ?? (source.model.fields.some(field=>field.key===targetField) ? targetField! : "")
    const fields = [choice("","Choose a source field"),choice("reference","Record reference"),...source.model.fields.map(field=>choice(field.key,field.label))]
    f.select("column" + columns.indexOf(column),column,fields,initial)
  }
  if (!columns.length) f.note("This import uses only its record reference. Add a mapped source column in Data if you need additional fields.")
  const missing = requiredMappings(app)
  if (missing.length) f.note("Map required target fields in Data before importing: " + missing.join(", ") + ".")
  const access = eligiblePeople(project,source,app,people)
  f.note("Existing access · " + access.readers + " can read from " + source.title + " · " + access.creators + " can create in " + app.title)
  f.note("People with both roles · " + (access.together.join(", ") || "No one is currently assigned both roles"))
  if (existing?.app === source.id) f.note(existing.inbox
    ? "Review new records in My work. Open the full import on the page to compare existing references."
    : "Open the page in Work to review source records. It uses this page’s mappings and data steps.")
  if (!editor.assign) {
    f.note("Assign permission is required to change this connection.")
    return
  }
  f.action("save","Save record source",(values:Values)=>{
    if (missing.length) throw Error("Map required target fields in Data first: " + missing.join(", ") + ".")
    if (values.inbox !== "yes" && values.inbox !== "no") throw Error("Choose whether new source records appear in My work.")
    if (values.inbox === "yes" && !values.view) throw Error("Choose a saved source view before adding its records to My work.")
    const feed:RecordFeed={app:source.id,view:values.view!,columns:columns.map((column,index)=>({column,field:values["column"+index]!})),
      ...(values.inbox === "yes" ? {inbox:true} : {})}
    const candidate={...project,apps:project.apps.map(item=>item.id===app.id?{...item,feed}:item)}
    checkFeeds(candidate)
    app.feed=feed
    return {item:source.id,message:"Record source saved in this draft."}
  })
  if (existing) f.action("remove","Disconnect source",()=>{
    delete app.feed
    return {message:"Record source disconnected in this draft. The target page’s mappings remain available for CSV imports."}
  },"danger")
}
