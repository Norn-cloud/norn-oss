import type { AppDesign, AppTerm } from "../exact/blueprint.ts"
import { entry, type Active, type Form } from "./studio-form.ts"

type VocabularyKey = { key: string; label: string; detail: string }
const locales = ["en","fr","es","ar"] as const
const controls = /[\x00-\x1f\x7f\u202a-\u202e\u2066-\u2069]/
const maxCharacters = 80
const maxBytes = 240
const labelFor = (app: AppDesign, key: string) => {
  const [kind, ...parts] = key.split("/")
  const id = parts.join("/")
  if (key === "record") return {label:"Record noun",detail:"Include an article when the language needs one."}
  if (kind === "field") return {label:app.model.fields.find(field => field.key === id)?.label ?? id,detail:"Field"}
  if (kind === "action") return {label:app.model.steps.find(step => step.key === id)?.label ?? id,detail:"Workflow action"}
  if (kind === "role") return {label:app.model.roles.find(role => role.key === id)?.label ?? id,detail:"Role"}
  return {label:id,detail:"Stage"}
}
function knownKeys(app: AppDesign): VocabularyKey[] {
  const stages = [...new Set([app.model.initial,...app.model.steps.flatMap(step => [step.from,step.to])])]
  return [
    {key:"record",...labelFor(app,"record")},
    ...app.model.fields.map(field => ({key:"field/"+field.key,...labelFor(app,"field/"+field.key)})),
    ...app.model.steps.map(step => ({key:"action/"+step.key,...labelFor(app,"action/"+step.key)})),
    ...app.model.roles.map(role => ({key:"role/"+role.key,...labelFor(app,"role/"+role.key)})),
    ...stages.map(stage => ({key:"stage/"+stage,...labelFor(app,"stage/"+stage)})),
  ]
}

export function checkVocabulary(app: AppDesign): void {
  const entries = app.vocabulary ?? []
  if (!Array.isArray(entries)) throw Error("Company wording must be a list.")
  const valid = new Set(knownKeys(app).map(item => item.key))
  const seen = new Set<string>()
  for (const term of entries) {
    if (!term || typeof term.key !== "string" || !valid.has(term.key)) throw Error("Company wording contains an unknown term.")
    if (seen.has(term.key)) throw Error("Company wording repeats a term.")
    seen.add(term.key)
    let supplied = false
    for (const locale of locales) {
      const value = term[locale]
      if (typeof value !== "string") throw Error("Company wording must be text.")
      if (!value.trim()) continue
      supplied = true
      if (Array.from(value).length > maxCharacters || new TextEncoder().encode(value).length > maxBytes)
        throw Error("Company wording is too long.")
      if (controls.test(value)) throw Error("Company wording cannot contain control characters.")
    }
    if (!supplied) throw Error("Enter at least one translation or clear this term.")
  }
}

export function pruneVocabulary(app: AppDesign): void {
  if (!app.vocabulary) return
  const valid = new Set(knownKeys(app).map(item => item.key))
  app.vocabulary = app.vocabulary.filter(term => valid.has(term.key))
}

export function vocabulary(f: Form, {app}: Active) {
  const known = knownKeys(app)
  const entries = app.vocabulary ?? []
  const rows = known.map(item => {
    const term = entries.find(candidate => candidate.key === item.key)
    return entry(item.key,item.label,item.detail,term ? (term.en || term.fr || term.es || term.ar) : "Using default wording")
  })
  const selected = f.list("Company wording","Give familiar names for records, fields, actions, roles and stages. Saved translations change sentence labels only.","Terms",rows,"record")
  const item = known.find(candidate => candidate.key === selected)
  if (!item) return
  const current = entries.find(term => term.key === item.key)
  f.heading(current ? "Edit company term" : "Add company term",item.key)
  if (item.key === "record") {
    f.field("en","English · include the article",current?.en ?? "",[],"For example, the leave request.")
    f.field("fr","Français · avec l’article",current?.fr ?? "",[],"Par exemple, la demande de congé.")
    f.field("es","Español · con artículo",current?.es ?? "",[],"Por ejemplo, la solicitud de permiso.")
    f.field("ar","العربية · اسم مع أداة التعريف",current?.ar ?? "",[],"مثل طلب الإجازة.")
  } else {
    f.field("en","English",current?.en ?? "",[],"The name shown in English sentences.")
    f.field("fr","Français",current?.fr ?? "",[],"Nom affiché dans les phrases françaises.")
    f.field("es","Español",current?.es ?? "",[],"Nombre que aparece en las frases en español.")
    f.field("ar","العربية",current?.ar ?? "",[],"الاسم الظاهر في العبارات العربية.")
  }
  f.note("Leave a language blank to use the default wording. Stored keys and field values stay the same.")
  f.action("save","Save company term",values => {
    const next: AppTerm[] = [...entries.filter(term => term.key !== item.key),{
      key:item.key,en:values.en!,fr:values.fr!,es:values.es!,ar:values.ar!,
    }]
    checkVocabulary({...app,vocabulary:next})
    app.vocabulary = next
    return {item:item.key,message:"Company wording saved."}
  })
  f.action("clear","Reset to defaults",() => {
    app.vocabulary = entries.filter(term => term.key !== item.key)
    return {item:item.key,message:"Custom wording cleared. Default sentence labels are active."}
  },"quiet")
}
