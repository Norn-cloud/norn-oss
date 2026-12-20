import { additional } from "./studio-rules.ts"
import { mappingSamples } from "./studio-mapping.ts"
import { receivableColumns } from "../exact/receivables-import.ts"
import type { TestImport } from "./studio-import.ts"
import { resolveApps } from "./studio-ontology.ts"
import { objectGrants } from "./studio-permissions.ts"
import type { DataStep, FieldMap } from "../exact/blueprint.ts"
import { checkPipeline, clearTestInput, mappingPreview, saveTestInput} from "../exact/pipeline.ts"
import { choice, entry, fieldValue, keyFor, names, options, type Active, type Form, type Values } from "./studio-form.ts"

const transforms = [choice("copy","As supplied"),choice("trim","Trim spaces"),choice("lower","Lowercase"),
  choice("upper","Uppercase"),choice("constant","Constant")]
const operations = [...options("trim","lower","upper","replace","prefix","suffix"),choice("copy","Copy field"),
  choice("require","Require value"),choice("reject","Reject value")]

function example({app}: Active) {
  const csv = app.pipeline!
  const columns = [...new Set([csv.keyColumn,...csv.fields.filter(m => m.transform !== "constant").map(m => m.column)])]
  const sample = (column: string) => {
    const key = csv.fields.find(m => m.transform !== "constant" && m.column === column)?.field
    if (app.kind === "receivables" && key) return receivableColumns.find(field => field.key === key)!.example
    if (column === csv.keyColumn) return "EX-001"
    const field = app.model.fields.find(f => f.key === key)
    if (field) return ({int:"120",text:"Example",date:"2026-03-01",bool:"true"})[field.kind]
    return "Sample"
  }
  const format = (values: string[]) => values.map(v => /[",]/.test(v) ? '"' + v.replaceAll('"','""') + '"' : v).join(",")
  return format(columns) + "\n" + format(columns.map(sample))
}

export function data(f: Form, ctx: Active, trial:TestImport) {
  const {app} = ctx
  const flow = app.pipeline!
  const fields = app.kind === "receivables" ? receivableColumns : app.model.fields
  const fieldLabel = (key: string) => fields.find(field => field.key === key)?.label ?? names(key)
  f.panel.item=f.panel.item.replace(/^(condition|skip|join)\//,"step/")
  const key = f.list("Data","Map incoming columns, apply steps in order, then check rows before importing them from Work.","Pipeline",[
    entry("@",flow.name,"CSV source · key " + flow.keyColumn),
    ...flow.fields.map(m => entry("field/" + m.field,fieldLabel(m.field),m.column + " → " + m.field,m.transform)),
    ...(flow.steps ?? []).map((s,i) => entry("step/" + s.key,(i+1) + ". " + s.label,fieldLabel(s.field),s.operation)),
    ...(app.kind === "records" ? [entry("outbound","Outbound preview",app.outbound?.destination ?? "No destination declared")] : []),
    entry("records","Typed records"),
    entry("+","+ Add data step"),
    entry("?","Test mapping","Preview rows without writing"),
  ])
  if (key === "outbound" && app.kind === "records") {
    f.heading("Outbound preview","Declare the fields a patch would include. Review release shows proposals only. No account is connected and nothing is sent.")
    f.field("destination","Destination path",app.outbound?.destination ?? "",[],"For example, locations. Each record key becomes the last part of the path.")
    for (const field of app.model.fields)
      f.field("out_" + field.key,field.label,app.outbound?.fields.find(item=>item.field===field.key)?.property ?? "",[],
        "Enter the destination property or leave blank to exclude this field.")
    f.action("save","Save outbound preview",v=>{
      const destination=fieldValue(v,"destination").trim()
      const fields=app.model.fields.flatMap(({key:field})=>{
        const property=fieldValue(v,"out_"+field).trim()
        return property ? [{field,property}] : []
      })
      if (!destination && !fields.length) delete app.outbound
      else app.outbound={destination,fields}
      checkPipeline(app)
      return {}
    })
    return
  }
  if (key === "@") {
    f.heading("Source and key","The key identifies a row across retries. The file stays local until you ask to check it.")
    f.field("name","Import name",flow.name)
    f.field("keyColumn","Key column",flow.keyColumn,[],"Enter a header exactly as it appears in the source file.")
    f.action("save","Save source",v => {
      flow.name = fieldValue(v,"name")
      flow.keyColumn = fieldValue(v,"keyColumn")
      checkPipeline(app)
      return {}
    })
    if (app.feed) f.note("A record source also uses this key. Disconnect it under Record source before changing which columns are mapped.")
    f.note("Expected header", example(ctx).split("\n")[0]!)
    return
  }
  if (key === "?" || key === "records") {
    const saved = app.sampleCsv ?? ""
    f.heading(key === "records" ? "Saved sample trace" : "Test mapping","Preview how fields map, then test the import with a person’s draft duties.")
    f.field("csv","CSV with headers",saved || example(ctx),[], "Use invented data. Saved samples stay in drafts and release history. Limit saved files to 12 KiB and 10 rows.",true)
    if (saved && key === "records") f.panel.samples = mappingSamples(app,mappingPreview(app,saved))
    if (saved) f.note("Saved test input",`${new TextEncoder().encode(saved).length} bytes · ${saved.replace(/\r?\n+$/g, "").split(/\r?\n/).length-1} rows`)
    const imports = new Set(objectGrants(ctx.project).filter(grant => grant.source === app.source &&
      (app.kind === "receivables" || app.model.roles.some(role => role.key === grant.role && role.create))).map(grant => grant.user))
    const primary = ctx.people.find(person => imports.has(person.id))
    f.select("testAs","Test as",ctx.people.map(person => choice(person.id,person.name)),primary?.id,
      "Run up to 10 rows with this person’s draft duties in a fresh test workspace. Live data stays separate.")
    f.action("check","Preview rows",v => {
      const preview = mappingPreview(app,fieldValue(v,"csv"))
      const {rows} = preview
      const samples = mappingSamples(app,preview)
      const held = rows.filter(r => r.error).length
      return { readOnly:true,samples,message:(rows.length-held) + " mapped · " + held + " held · Mapping only. Run a test import to check rules and access.",
        lines:samples.length ? (samples.length < rows.length ? ["Showing the first 10 rows."] : []) : rows.slice(0,10).map(row => {
          const stages = row.steps.map(step => step.label + (step.skipped ? " · skipped · " : ": ") + step.input.slice(0,60) + " → " + step.output.slice(0,60) + (step.error ? " · " + step.error : "")).join(" | ")
          return ("Row " + row.line + " · " + row.key + " · " + (row.error || row.values.map(pair => pair.field + " = " + pair.value.slice(0,80)).join(" · ")) + (stages ? " · " + stages : "")).slice(0,640)
        }).concat(rows.length > 10 ? ["Showing the first 10 rows."] : []) }
    })
    f.action("run","Run test import",async v => ({
      readOnly:true,...await trial(f.panel.stamp,app.id,fieldValue(v,"testAs"),fieldValue(v,"csv")),
    }),"quiet")
    f.action("save-sample","Save test input",v => {
      const saved = saveTestInput(app,fieldValue(v,"csv"))
      return {item:"?",message:`Saved ${saved.rows} test rows (${saved.bytes} bytes) to this draft.`}
    },"quiet")
    if (app.sampleCsv) f.action("clear-sample","Clear test input",() => {
      clearTestInput(app)
      return {item:"?",message:"Saved test input cleared from this draft."}
    },"quiet")
    return
  }
  const mapping = flow.fields.find(map => "field/" + map.field === key)
  if (mapping) {
    f.heading("Map " + fieldLabel(mapping.field),"Destination · " + mapping.field)
    f.field("column","Source column or constant",mapping.column)
    f.select("transform","Transform",transforms,mapping.transform)
    f.action("save","Save mapping",v => {
      mapping.column = fieldValue(v,"column")
      mapping.transform = fieldValue(v,"transform") as FieldMap["transform"]
      checkPipeline(app)
      return {}
    })
    const source = resolveApps(ctx.project).find(other => other.id === app.feed?.app)
    const from = app.feed?.columns.find(column => column.column === mapping.column)
    if (source && from && mapping.transform !== "constant") {
      const field = source.model.fields.find(field => field.key === from.field)
      f.note("Record source",source.title + " · " + (field?.label || "Reference") + " → " + fieldLabel(mapping.field))
      f.note("To change which columns are mapped, disconnect the record source and reconnect it after editing.")
    }
    f.note("This describes how a future import will run. To inspect an actual write, open its receipt in Work.")
    return
  }
  const steps = flow.steps ?? []
  const step = steps.find(s => key === "step/" + s.key)
  f.heading(step?.label ?? "New data step","Steps run in order after mapping. A condition decides whether to run this step. Invalid inputs are held for correction.")
  f.field("label","Step label",step?.label)
  if (!step) f.field("key","Step key","",[],"Optional. A stable key is generated from the label.")
  f.select("field","Target field",flow.fields.map(m => choice(m.field,fieldLabel(m.field))),step?.field)
  f.select("operation","Operation",operations,step?.operation)
  f.field("value","Value or source field",step?.value,[],"For Copy field, use the field key. Leave Require value blank to require nonempty text.")
  f.field("replacement","Replace with",step?.replacement,[],"Only for the Replace operation.")
  const when = app.kind==="records" ? additional(f,app.model.fields,"when",step?.when) : undefined
  function proposed(v:Values) {
    const guards=when?.(v)
    const next:DataStep = {key:step?.key ?? (fieldValue(v,"key") || keyFor(fieldValue(v,"label"))),label:fieldValue(v,"label"),field:fieldValue(v,"field"),
      operation:fieldValue(v,"operation") as DataStep["operation"],value:["upper","lower","trim"].includes(fieldValue(v,"operation"))?"":fieldValue(v,"value"),
      replacement:fieldValue(v,"operation")==="replace"?fieldValue(v,"replacement"):"",...(guards?.length?{when:guards}:{})}
    const sequence=step?steps.map(item=>item===step?next:item):[...steps,next]
    const candidate={...app,pipeline:{...flow,steps:sequence}}
    checkPipeline(candidate)
    return {candidate,next}
  }
  f.action("save",step ? "Save data step" : "Add data step",v => {
    const {candidate,next}=proposed(v)
    app.pipeline=candidate.pipeline
    return {item:"step/" + next.key}
  })
  if (app.sampleCsv) {
    const input=app.sampleCsv
    f.action("run","Test with saved rows",v=>{
      const {candidate,next}=proposed(v)
      const preview=mappingPreview(candidate,input)
      let ran=0,skipped=0,held=0,unreached=0
      const lines=preview.rows.map(row=>{
        const current=row.steps.find(item=>item.key===next.key)
        const prefix="Row "+row.line+" · "+row.key+" · "
        if (!current) {
          unreached++
          return prefix+"Did not reach this step · "+row.error.slice(0,200)
        }
        if (current.error) {
          held++
          return prefix+"Held · "+current.error.slice(0,200)
        }
        if (current.skipped) {
          skipped++
          return prefix+"Skipped · "+current.input.slice(0,100)
        }
        ran++
        return prefix+current.input.slice(0,100)+" → "+current.output.slice(0,100)
      })
      return {readOnly:true,lines,message:"This step · "+ran+" ran · "+skipped+" skipped · "+held+" held"+(unreached?" · "+unreached+" never reached this step":"")+". No changes saved."}
    },"quiet")
  } else f.note("Save invented input under Test mapping to try this step before saving it.")
  if (step) {
    f.reorder(steps,step,"Step")
    f.action("remove","Remove step",() => {
      steps.splice(steps.indexOf(step),1)
      return { item:"@" }
    },"danger")
  }
}
