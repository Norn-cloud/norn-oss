import type { Comparison, RecordView } from "../exact/blueprint.ts"
import { checkViews } from "../exact/record-views.ts"
import { choice, entry, fieldValue, keyFor, option, type Active, type Form, type Values } from "./studio-form.ts"

const operators = [
  choice("present","Has a value"),choice("eq","Equals"),choice("ne","Differs from"),
  choice("gt","Above"),choice("ge","At least"),choice("lt","Below"),choice("le","At most"),
]
const describe = (view: RecordView) => `${view.stage ? view.stage.replaceAll("_"," ") : "All stages"} · ${view.conditions.length ? `${view.conditions.length} condition${view.conditions.length === 1 ? "" : "s"}` : "all records"}`

export function views(f: Form, {app}: Active) {
  if (app.kind !== "records") throw Error("Saved views are available for record apps.")
  checkViews(app)
  const views = app.views ?? (app.views = [])
  const selected = f.list("Saved views","Create named queues for records already visible in this app.","Views",[
    ...views.map(view => entry(view.key,view.label,describe(view))),
    entry("+","+ Add saved view"),
  ])
  const target = views.find(view => view.key === selected)
  const stages = [choice("","All stages"),...[...new Set([app.model.initial,...app.model.steps.flatMap(step => [step.from,step.to])])].map(stage => choice(stage,stage.replaceAll("_"," ")))]
  f.heading(target ? "Edit saved view" : "New saved view",target ? "Changes apply to this app's Work queue." : "Choose a stage, then add optional field conditions.")
  f.field("label","View name",target?.label)
  if (!target) f.field("key","Stable key","",[],"Optional. Use lowercase letters, digits and underscores.")
  f.select("stage","Stage",stages,target?.stage)
  f.select("combine","Match conditions",[choice("all","All conditions"),choice("any","Any condition")],target?.combine)
  const fields = app.model.fields
  const conditions = Array.from({length:8},(_,index) => target?.conditions[index])
  conditions.forEach((condition,index) => {
    const prefix = `condition${index+1}_`
    const fieldOptions = fields.map(option)
    fieldOptions.unshift(choice("","No condition"))
    f.select(prefix+"field",`Condition ${index+1} field`,fieldOptions,condition?.field ?? "")
    f.select(prefix+"operator",`Condition ${index+1} test`,operators,condition?.operator ?? "present")
    f.field(prefix+"value",`Condition ${index+1} value`,condition?.value ?? "")
  })
  const prepare = (values:Values) => {
    const key = target?.key ?? (fieldValue(values,"key") || keyFor(fieldValue(values,"label")))
    const nextConditions:Comparison[] = []
    for (let index=0; index<8; index++) {
      const field = values[`condition${index+1}_field`]
      if (!field) continue
      const operator = fieldValue(values,`condition${index+1}_operator`) as Comparison["operator"]
      nextConditions.push({field,operator,value:operator === "present" ? "" : fieldValue(values,`condition${index+1}_value`)})
    }
    const next:RecordView = {key,label:fieldValue(values,"label"),stage:fieldValue(values,"stage"),combine:fieldValue(values,"combine") as RecordView["combine"],conditions:nextConditions}
    const candidate = [...views]
    const index = target ? candidate.indexOf(target) : -1
    if (index >= 0) candidate[index] = next
    else candidate.push(next)
    checkViews({...app,views:candidate})
    return {candidate,next}
  }
  f.action("save",target ? "Save view" : "Add view",values => {
    const {candidate,next} = prepare(values)
    app.views = candidate
    return {item:next.key,message:target ? "Saved view updated in this draft." : "Saved view added to this draft."}
  })
  if (target) {
    f.reorder(views,target,"Saved view")
    f.action("remove","Remove view",() => {
      views.splice(views.indexOf(target),1)
      return {item:"",message:"Saved view removed from this draft."}
    },"danger")
  }
}
