import type { PageBlock } from "../exact/blueprint.ts"
import { checkBlocks } from "../exact/record-blocks.ts"
import { choice, entry, fieldValue, stableKey, type Active, type Form, type Values } from "./studio-form.ts"

const kinds = [choice("instruction","Instruction"),choice("field","Selected record field"),
  choice("total","Total whole number field"),choice("count","Record count"),choice("list","Field values")]
const stages = ({app}: Active) => [...new Set(["",app.model.initial,...app.model.steps.flatMap(step => [step.from,step.to])])]
  .map(stage => choice(stage,stage || "All stages"))
const controls = /[\x00-\x1f\x7f\u202a-\u202e\u2066-\u2069]/

function saveKey(values: Values, before?: PageBlock) {
  return before?.key ?? (fieldValue(values,"key") || stableKey(fieldValue(values,"label")))
}

export function blocks(f: Form, ctx: Active) {
  const {app} = ctx
  const saved = app.blocks ?? (app.blocks = [])
  const addItems = ["field","count","list","instruction",...(app.model.fields.some(field => field.kind === "int") ? ["total"] : [])]
  const selected = f.list("Page blocks","Add instructions and record summaries to shape the app around the work people do.","Blocks",[
    ...saved.map(block => entry(block.key,block.label,block.kind,block.stage || "All stages")),
    entry("+","+ Add block"),
    ...addItems.map(kind => entry("+"+kind,"+ Quick add · " + kind.replace(/^./,letter => letter.toUpperCase()))),
  ],saved[0]?.key ?? "+")
  const block = saved.find(candidate => candidate.key === selected)
  const quickKind = selected.startsWith("+") && selected !== "+" ? selected.slice(1) : ""
  f.heading(block?.label ?? "New page block",block ? "Block key · " + block.key : "Blocks appear in the Work queue and selected record preview.")
  f.field("label","Label",block?.label ?? (quickKind === "" ? "" : quickKind.replace(/^./,letter => letter.toUpperCase())))
  if (!block) {
    f.field("key","Permanent ID","",[],"Optional. Generated from the label.")
    f.permanent("key","key","label")
    f.rest("stage")
  }
  const kind = (block?.kind ?? quickKind) || "field"
  f.select("kind","Type",kinds,kind)
  const fields = [choice("",kind === "count" ? "No field filter" : "Choose a field"),...app.model.fields.map(field => choice(field.key,field.label))]
  const candidate = kind === "total" ? app.model.fields.find(field => field.kind === "int") : app.model.fields[0]
  f.select("field","Field",fields,block?.field ?? (kind === "count" || kind === "instruction" ? "" : candidate?.key))
  f.select("stage","Stage",stages(ctx),block?.stage ?? "")
  f.field("text","Instruction text",block?.text ?? (quickKind === "instruction" ? "A concise instruction for this team." : ""),[],"Used by the Instruction block.")
  f.action("save",block ? "Save block" : "Add block",values => {
    const next: PageBlock = {
      key:saveKey(values,block),label:fieldValue(values,"label"),kind:fieldValue(values,"kind") as PageBlock["kind"],
      field:fieldValue(values,"kind") === "instruction" ? "" : fieldValue(values,"field"),
      stage:fieldValue(values,"kind") === "instruction" || fieldValue(values,"kind") === "field" ? "" : fieldValue(values,"stage"),
      text:fieldValue(values,"kind") === "instruction" ? fieldValue(values,"text") : "",
    }
    if (!next.label.trim() || next.label.length > 80 || controls.test(next.label) ||
        next.text.length > 240 || controls.test(next.text)) throw Error("Use a short label and text without control characters.")
    if (next.kind === "total" && app.model.fields.find(field => field.key === next.field)?.kind !== "int")
      throw Error("Choose a whole-number field for the total.")
    const candidate = [...saved]
    if (block) candidate[saved.indexOf(block)] = next
    else candidate.push(next)
    checkBlocks({...app,blocks:candidate})
    if (block) saved[saved.indexOf(block)] = next
    else saved.push(next)
    return { item:next.key,message:"Page block saved to the draft." }
  })
  if (block) {
    f.reorder(saved,block,"Block")
    f.action("remove","Remove block",() => {
      saved.splice(saved.indexOf(block),1)
      return { item:"",message:"Page block removed from the draft." }
    },"danger")
  }
  if (kind === "count" || kind === "total")
    f.note("With partial data, counts are lower bounds and totals are unavailable.")
}
