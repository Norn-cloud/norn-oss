import { strict as assert } from "node:assert"
import type { DecisionRow } from "../exact/studio-view.ts"
import { makeDesign } from "./studio-project.ts"
import { starterModel } from "./model-source.ts"
import { decisionRows } from "./studio-decisions.ts"

function assertUniqueCodes(rows:DecisionRow[]) {
  assert.equal(new Set(rows.map(row=>row.code)).size,rows.length,"one row represents each refusal code")
  assert(rows.every(row=>row.id&&row.action&&row.scope&&row.requirement&&row.reason&&row.code))
}

const app=makeDesign("records","Leave requests","People","leave-requests")
app.model=starterModel()
app.model.fields.push({key:"days",label:"Days",kind:"int",required:true})
app.model.rules.push({key:"valid_days",label:"Choose between 1 and 30 days",on:"approve",field:"days",operator:"ge",value:"1",
  conditions:[{field:"days",operator:"le",value:"30"}],combine:"all",when:[{field:"name",operator:"present",value:""}]})
app.model.steps.find(step=>step.key==="approve")!.when=[{field:"days",operator:"gt",value:"10"}]

const createRows=decisionRows(app,"create")
assertUniqueCodes(createRows)
assert.deepEqual(createRows.map(row=>row.code),["action.permission_denied","company_leave_requests.missing_field"])
assert.equal(createRows[0]?.requirement,"Editor")

const editRows=decisionRows(app,"edit")
assertUniqueCodes(editRows)
assert.equal(editRows[0]?.requirement,"Editor")
assert.deepEqual(editRows.map(row=>row.code).slice(1,3),["company_leave_requests.edit_locked","company_leave_requests.missing_field"])

const approveRows=decisionRows(app,"approve")
assertUniqueCodes(approveRows)
assert.deepEqual(approveRows.map(row=>row.code),["action.permission_denied","company_leave_requests.wrong_stage","company_leave_requests.independent_step","company_leave_requests.route_condition","company_leave_requests.valid_days"])
assert.equal(approveRows[3]?.requirement,"Days is above 10")
assert.equal(approveRows[4]?.when,"Name has a value")
assert.equal(approveRows[4]?.requirement,"Days is at least 1 and Days is at most 30")
assert.equal(approveRows[4]?.reason,"Choose between 1 and 30 days")

console.log("Studio decision checks passed for refusal order, rule conditions and unique refusal codes.")
