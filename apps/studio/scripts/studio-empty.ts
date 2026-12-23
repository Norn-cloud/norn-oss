import { sourceApp } from "./studio-source-rules.ts"
import type { Form } from "./studio-form.ts"

const start = (f: Form) => f.action("start","Create a page",()=>({readOnly:true,app:"",section:"apps",item:"+records",message:""}))

export function emptyData(f: Form) {
  f.panel.title="Data"
  f.panel.item=""
  f.heading("Bring in records from a file","Choose which column goes into which field, and check the rows before they are saved.")
  f.note("Each page you create here gets its own import.")
  start(f)
}

export function emptyWorkflow(f: Form,source: string) {
  f.panel.title="Workflow"
  f.panel.item=""
  f.heading("Set the steps of the work","Say which stages a record goes through, who does each step and when it is allowed.")
  if (!source) f.note("Each page you create here gets its own steps.")
  else {
    f.note("The steps of these records are set in the source, so they can’t be changed here. You can add rules to them.")
    f.action("rules","Edit rules",()=>({readOnly:true,app:sourceApp(source),section:"rules",item:"",message:""}))
    return
  }
  start(f)
}
