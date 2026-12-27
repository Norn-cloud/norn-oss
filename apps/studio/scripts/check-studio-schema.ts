import { deepStrictEqual } from "node:assert/strict"
import { DecisionCaseSchema, decodeAppDesign, decodeBlueprint, decodeLegacyAppDesign, decodeLegacyBlueprint, decodeStrict, recordCreateCommandSchema } from "../exact/studio-schema.ts"
import { WorkCatalogSchema, WorkPageSchema, boundCommandSchema, type WorkBinding } from "../exact/studio-boundary.ts"
import { makeDesign } from "./studio-project.ts"
import { projectOf, readBlueprint } from "./studio-ontology.ts"

function assert(value: unknown, message: string): asserts value {
  if (!value) throw Error(message)
}
function rejects(value: unknown, message: string) {
  try { decodeBlueprint(value) } catch { return }
  throw Error(message)
}
function rejectsRun(run: () => unknown, message: string) {
  try { run() } catch { return }
  throw Error(message)
}

const app = makeDesign("records", "Requests", "Operations", "requests")
const blueprint = projectOf([app])
deepStrictEqual(decodeBlueprint(blueprint), blueprint, "current company blueprint round-trips through its strict schema")
deepStrictEqual(decodeAppDesign(app), app, "resolved app design round-trips through its strict schema")

const domain={namespace:"desk",version:"1.0.0",scope:["org" as const],access:"desk.ops",interfaces:[],settings:[],declarations:[]}
const note={name:"note",type:{kind:"text" as const,maxBytes:64}}
const ticket=(field:object)=>({...blueprint,domains:[{...domain,objects:[{name:"Ticket",fields:[field],links:[],implements:[],unique:[],ownedRows:[]}]}]})
deepStrictEqual(readBlueprint(ticket({...note,collaborative:{driver:"loro"}})),readBlueprint(ticket(note)),"a saved draft opens after the retired editing option is dropped")

const work={objects:blueprint.objects,apps:blueprint.apps}
deepStrictEqual(decodeStrict(WorkCatalogSchema,work),work)
for (const hidden of ["examples","sampleCsv","vocabulary","scenario","model","bindings"])
  rejectsRun(()=>decodeStrict(WorkCatalogSchema,{...work,apps:[{...work.apps[0],[hidden]:[]}]}),"Work cannot receive "+hidden)
const binding:WorkBinding={action:"company_requests.submit",scope:"record",after:"record",ids:["record"],roles:["company_requests_editor"],inputs:[]}
const published={id:"requests",title:"Requests",source:"company_requests.Record",size:12,accent:"indigo",bindings:[binding],definition:"a".repeat(64)}
deepStrictEqual(decodeStrict(WorkPageSchema,published),published)
rejectsRun(()=>decodeStrict(WorkPageSchema,{...published,bindings:[{...binding,permissions:[]}]}),"unexpected binding data")
rejectsRun(()=>decodeStrict(WorkPageSchema,{...published,size:25}),"page beyond admitted size")
const submit={action:binding.action,ids:{record:"request-1"},input:{}}
const noFields=boundCommandSchema(binding)
deepStrictEqual(decodeStrict(noFields,submit),submit)
for (const input of [{extra:"surprise"},1,null,[]])
  rejectsRun(()=>decodeStrict(noFields,{...submit,input}),"an action with no inputs accepts only an empty object")
for (const ids of [{},{record:" "},{record:"request-1",extra:"target"}])
  rejectsRun(()=>decodeStrict(noFields,{...submit,ids}),"exact target required for each action")
const withFields=boundCommandSchema({...binding,inputs:[{name:"previous",kind:"int"},{name:"amount",kind:"decimal"},{name:"paid",kind:"bool"}]})
const correct={previous:1,amount:"1.00",paid:false}
decodeStrict(withFields,{...submit,input:correct})
for (const edit of [{previous:0.1},{previous:2**53},{amount:1},{amount:"1e2"},{paid:"true"},{extra:"field"}])
  rejectsRun(()=>decodeStrict(withFields,{...submit,input:{...correct,...edit}}),"admitted input type and name required")

const legacyApp = structuredClone(app) as Record<string, unknown>
for (const key of ["source", "name", "nativeLabel", "bindings"]) delete legacyApp[key]
legacyApp.model={...app.model,steps:app.model.steps.map(step=>({...step,after:"record"}))}
const legacy = {apps:[legacyApp],assignments:[],groups:[]}
assert(decodeLegacyBlueprint(legacy).apps.length === 1, "legacy blueprint format remains decodable for migration")
assert(decodeLegacyAppDesign(legacyApp).kind === "records", "legacy app format remains decodable for migration")
const {source:_,name:_name,bindings:_bindings,...finance}=makeDesign("receivables","Receivables","Finance","receivables")
const historicalCase={key:"7fd65317f61ce4cd1674",label:"Earlier case",steps:[]}
const legacyFinance={...finance,examples:[historicalCase]}
assert(decodeLegacyAppDesign(legacyFinance).model.initial === "", "empty finance initial stage remains valid in legacy models")
assert(decodeStrict(DecisionCaseSchema,historicalCase).key === historicalCase.key, "historical decision case keys remain valid")

const commandModel={...app.model,fields:[...app.model.fields,{key:"amount",label:"Amount",kind:"int" as const,required:false},{key:"due_date",label:"Due date",kind:"date" as const,required:true}]}
const commandSchema=recordCreateCommandSchema({model:commandModel,history:true})
const command={ids:{record:"request-1",event:"request-1-1"},input:{reference:"request-1",...Object.fromEntries(commandModel.fields.map(field=>[field.key,field.kind === "int" ? 0 : field.kind === "bool" ? false : field.kind === "date" ? "2026-03-01" : "Sample"]))},idempotencyKey:"request-1-create"}
decodeStrict(commandSchema,command)
for (const amount of [-1_000_000_000,1_000_000_000])
  decodeStrict(commandSchema,{...command,input:{...command.input,name:"ö".repeat(60),due_date:"2028-02-29",amount}})
for (const invalid of [{name:"ö".repeat(61)},{amount:-1_000_000_001},{amount:1_000_000_001},{amount:1.5}])
  rejectsRun(()=>decodeStrict(commandSchema,{...command,input:{...command.input,...invalid}}),"reject values outside the native limits")
rejectsRun(()=>decodeStrict(commandSchema,{...command,unexpected:true}), "command envelope extras must be rejected")
rejectsRun(()=>decodeStrict(commandSchema,{...command,ids:{...command.ids,unexpected:true}}), "unknown identifier properties must be rejected")
rejectsRun(()=>decodeStrict(commandSchema,{...command,input:{...command.input,unexpected:"value"}}), "unknown input fields must be rejected")
rejectsRun(()=>decodeStrict(commandSchema,{...command,input:{...command.input,amount:"not an integer"}}), "malformed typed values must be rejected")
rejectsRun(()=>decodeStrict(commandSchema,{...command,input:{...command.input,due_date:"2026-02-31"}}), "invalid calendar dates must be rejected")
const prototypeInput=Object.defineProperty({...command.input},"__proto__",{value:"blocked",enumerable:true})
rejectsRun(()=>decodeStrict(commandSchema,{...command,input:prototypeInput}), "prototype keys must be rejected")
const noHistorySchema=recordCreateCommandSchema({model:commandModel,history:false})
decodeStrict(noHistorySchema,{...command,ids:{record:"request-1"}})
rejectsRun(()=>decodeStrict(noHistorySchema,command), "event IDs must only appear when history is enabled")
rejectsRun(()=>decodeStrict(commandSchema,{...command,ids:{record:"request-1"}}), "history-enabled objects must require event IDs")
rejectsRun(()=>decodeStrict(commandSchema,{...command,idempotencyKey:""}), "idempotency keys must not be empty")

const unknown = structuredClone(blueprint)
Reflect.set(unknown.objects[0]!.model.fields[0]!,"unexpected",true)
rejects(unknown, "unknown nested authoring keys must be rejected")
const missing = structuredClone(blueprint)
Reflect.deleteProperty(missing.objects[0]!,"bindings")
rejects(missing, "missing company bindings must be rejected")
const wrongType = structuredClone(blueprint)
Reflect.set(wrongType.objects[0]!.model.fields[0]!,"required","yes")
rejects(wrongType, "wrong leaf types must be rejected")
const wrongShape = structuredClone(blueprint)
Reflect.deleteProperty(wrongShape.objects[0]!.model.roles[0]!,"create")
rejects(wrongShape, "missing nested values must be rejected")
for (const forbidden of ["model","kind","history","bindings","name","nativeLabel","duties","assignments"])
  rejects({...blueprint,apps:[{...blueprint.apps[0],[forbidden]:{}}]},"an app cannot own "+forbidden)

console.log("Studio schema checks passed for current, legacy and malformed authoring data.")
