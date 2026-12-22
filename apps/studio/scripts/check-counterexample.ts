import assert from "node:assert/strict"
import type { AppDesign, AppRule } from "../exact/blueprint.ts"
import { sampleScenario, runScenario } from "./studio-scenario.ts"
import { sampleValues } from "./studio-examples.ts"

const rule: AppRule = {
  kind: "different_creator", key: "different_creator", label: "A different person reviews leave",
  on: "approve", field: "", operator: "present", value: "",
  when: [{ field: "needs_review", operator: "eq", value: "true" }],
}
const app: AppDesign = {
  id: "leave-check",source:"company_leave_check",name:"Leave",bindings:{requester:"company_leave_check_requester",reviewer:"company_leave_check_reviewer"}, title: "Leave request", space: "work", accent: "indigo", size: 12, kind: "records",
  model: {
    fields: [
      { key: "name", label: "Name", kind: "text", required: true },
      { key: "days", label: "Days", kind: "int", required: true },
      { key: "needs_review", label: "Needs review", kind: "bool", required: false },
    ],
    roles: [{ key: "requester", label: "Requester", create: true, edit: true }, { key: "reviewer", label: "Reviewer", create: false, edit: false }],
    rules: [rule,{key:"valid_duration",label:"Use 1 to 30 days",on:"all",field:"days",operator:"ge",value:"1",
      conditions:[{field:"days",operator:"le",value:"30"}]}], initial: "draft", steps: [
      { key: "submit", label: "Submit leave request", from: "draft", to: "pending", role: "requester", independent: false },
      { key:"extended",label:"Approve long leave",from:"pending",to:"approved",role:"reviewer",independent:true,
        when:[{field:"days",operator:"gt",value:"10"}] },
      { key: "approve",when:[{field:"days",operator:"le",value:"10"}], label: "Approve leave request", from: "pending", to: "approved", role: "reviewer", independent: false },
    ],
  },
  pipeline: null, destinations: {},
}
const lowerBound: AppRule = {key:"lower_bound",label:"Meet the minimum",on:"create",field:"days",operator:"ge",value:"100"}
const impossibleGuard: AppRule = {...lowerBound,key:"impossible_guard",when:[{field:"days",operator:"ge",value:"100"},{field:"days",operator:"le",value:"-100"}]}
assert.throws(() => sampleValues(app,["create","approve"],impossibleGuard,false,{selectedWhen:"match"}),/No bounded example satisfied this rule.s prerequisites.*add an example in Scenarios/)
const routeRequiresGuard: AppRule = {...lowerBound,key:"route_requires_guard",on:"extended",when:[{field:"days",operator:"gt",value:"10"}]}
assert.throws(() => sampleValues(app,["create","extended"],routeRequiresGuard,false,{selectedWhen:"miss"}),/No bounded example made this rule.s prerequisites false.*step condition or another rule may require them/)
const people = [{id:"sam",roles:["requester","reviewer"]},{id:"kim",roles:["reviewer"]}]
for (const step of app.model.steps.filter(step => step.to === "approved")) {
  const cases = sampleScenario(app,people,step)
  const days = Number(cases[0]!.values.days)
  assert(step.key === "extended" ? days > 10 : days <= 10)
  const other = step.key === "extended" ? "approve" : "extended"
  const opposite = {...cases.at(-1)!,user:"kim",action:other,expect:"company_leave_check.route_condition"}
  assert.equal(runScenario(app,[...cases.slice(0,-1),opposite,...cases.slice(-1)],people).length,cases.length+1)
}
console.log("Impossible prerequisites, required routes and disjoint routes passed")
