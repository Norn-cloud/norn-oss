import type { CompanyPlaces } from "../exact/generated-model.ts"
import type { FinancePolicyReader } from "./studio-finance.ts"
import { StudioActionSchema } from "../exact/studio-boundary.ts"
import { looks } from "../exact/client-store.ts"
import { decodeStrict } from "../exact/studio-schema.ts"
import type { AppDesign, Blueprint } from "../exact/blueprint.ts"
import type { MappingSample, TraceStep, Control, Entry, Input, Pick, Selection, StudioPanel } from "../exact/studio-view.ts"
import type { PastReport } from "../exact/rule-table.ts"
import type { SourceObject } from "./source-access.ts"
import type { AccessObject } from "./studio-access-map.ts"
import type { Editor, Person } from "./studio-project.ts"

export type Result = Partial<Selection> & { message?: string; lines?: string[]; outcome?: string; stopped?: string; observed?: string; checks?: Entry[]; samples?: MappingSample[]; trace?: TraceStep[]; past?: PastReport; readOnly?: boolean; restart?: boolean }
export type Values = Record<string,string>
export function fieldValue(values:Values,key:string):string {
  const value=values[key]
  if (value===undefined) throw Error("The form changed. Reload the draft.")
  return value
}
export type Submit = (values: Values, digest:string) => Result | Promise<Result>
export type Context = { dir: string; project: Blueprint; people: Person[]; editor: Editor; financePolicy?:FinancePolicyReader; company?: CompanyPlaces; seen?:(user:string,roles:readonly string[])=>string[]; source?: readonly AccessObject[] | null; installed?: readonly SourceObject[] }
export type Active = Context & { app: AppDesign; objectOnly?: boolean }

export const quantity = (n:number,label:string,plural=label+"s") => n+" "+(n===1 ? label : plural)
export const choice = (id: string, label = id): Pick => ({ id, label })
export const entry = (id: string, label: string, detail = "", tag = "", at = ""): Entry => ({ id,label,detail,tag,...at ? {at} : {} })
export const option = ({key,label}: {key:string;label:string}) => choice(key,label)
export const options = (...ids: string[]) => ids.map(id => choice(id,id[0]!.toUpperCase()+id.slice(1)))
export const yesNo = [choice("yes","Yes"),choice("no","No")]
export const bool = (v: boolean | undefined) => v ? "yes" : "no"
export const keyFor = (text: string) => text.toLowerCase().replace(/[^a-z0-9]+/g,"_").replace(/^_|_$/g,"").slice(0,24)
export const stableKey = (text: string) => {
  const key = keyFor(text)
  if (/^[a-z]/.test(key) || !text.trim()) return key
  return key ? ("k_" + key).slice(0,24) : "k_" + [...text.trim()].reduce((sum,letter) => (sum * 31 + letter.codePointAt(0)!) >>> 0, 7).toString(36)
}
export const directions = [choice("record","Stay on record"),choice("queue","Return to queue")]
export const names = (s: string) => s.replaceAll("_"," ").replace(/^./, c => c.toUpperCase())

export function form(panel: StudioPanel) {
  const handlers = new Map<string,Submit>()
  function field(key: string, label: string, value = "", choices: Pick[] = [], hint = "", multiline = false) {
    const input: Input = { key,label,value,options:choices,hint,multiline,index:panel.fields.length }
    panel.fields.push(input)
  }
  function select(key: string, label: string, choices: Pick[], value?: string, hint = "") {
    if (!choices.length) throw Error("Set up " + label.toLowerCase() + " before continuing.")
    field(key,label,value ?? choices[0]!.id,choices,hint)
  }
  function chips(key:string,label:string,choices:Pick[],selected:readonly string[],hint:string,create=false) {
    panel.terms.push({id:key,kind:create?"creatable":"multiple",flag:false})
    field(key,label,selected.join(","),choices,hint)
  }
  function heading(title: string, description = "") {
    panel.heading = title
    panel.description = description
  }
  function list(title: string, caption: string, group: string, rows: Entry[], fallback = "") {
    panel.title = title
    panel.caption = caption
    panel.group = group
    panel.rows = rows
    if (!rows.some(row => row.id === panel.item)) panel.item = fallback || rows[0]?.id || ""
    return panel.item
  }
  function note(...lines: string[]) {
    panel.notes.push(...lines.filter(Boolean))
  }
  function action(id: string, label: string, handler: Submit, tone: Control["tone"] = "primary") {
    if (handlers.has(id)) throw Error("Duplicate editor command.")
    if (panel.stale && !["discard","export","rebase"].includes(id)) return
    handlers.set(id,handler)
    panel.controls.push({id,label,tone})
  }
  function reorder<T>(items: T[], item: T, label: string) {
    const index = items.indexOf(item)
    const move = (offset: number) => {
      items.splice(index,1)
      items.splice(index+offset,0,item)
      return { message: label + " moved." }
    }
    if (index > 0) action("up","Move up",() => move(-1),"quiet")
    if (index >= 0 && index < items.length-1) action("down","Move down",() => move(1),"quiet")
  }
  async function submit(raw: unknown) {
    const {command,values,digest} = decodeStrict(StudioActionSchema,raw)
    const handler = handlers.get(command)
    if (!handler || (command === "publish" && (!digest || digest !== panel.review)))
      throw Error("Reload this editor and review the available actions.")
    if (values.length !== panel.fields.length) throw Error("The form changed. Reload the draft.")
    const output: Values = Object.create(null)
    for (const {key,index,multiline,options} of panel.fields) {
      const value = values[index]
      const chips=panel.terms.find(t=>!t.flag && t.id===key && (t.kind==="creatable" || t.kind==="multiple"))
      if (chips && value!==undefined) {
        const ids=value.split(",").map(item=>item.trim()).filter(Boolean)
        if (new Set(ids).size!==ids.length || ids.some(id=>!options.some(option=>option.id===id) &&
            (chips.kind!=="creatable" || !/^[a-z][a-z0-9_.-]*$/.test(id))))
          throw Error("Choose distinct values for "+key+".")
      }
      if (value === undefined || value.length > (multiline ? 262144 : 512) ||
          (!chips && options.length && !(multiline && panel.terms.some(t=>t.id===key && t.flag)) && !options.some(o => o.id === value)) || (!multiline && /[\x00-\x1f\x7f\u202a-\u202e\u2066-\u2069]/.test(value)))
        throw Error("Check the value of " + key + ".")
      output[key] = multiline ? value : value.trim()
    }
    const result = await handler(output,digest)
    if (looks.has(command) && !result.readOnly) throw Error("Reload this editor and review the available actions.")
    return result
  }
  return { panel, field, select, chips, heading, list, note, action, reorder, submit }
}

export type Form = ReturnType<typeof form>
