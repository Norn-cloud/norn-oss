import assert from "node:assert/strict"
import { advisorySummary, findings } from "./studio-findings.ts"

const report = {
  admitted: true,
  receipt: { artifactSet: { base: [] } },
  diagnostics: { diagnostics: [] },
  redTeam: {
    readScopeBroaderThanWrite: [{
      objectType: "sample.Request", role: "reviewer", readPolicyId: "sample.policy",
      readRuleId: "read_Request", writeRuleIds: ["decide_Request"],
      missingConstraints: ['allOf:{"resource":{"name":"requested_by","op":"ne","value":{"principalAttribute":"subject_id"}}}'],
    }],
  },
  anchoring: {
    status: "complete", count: 1, findings: [{ artifactId: "sample.Request.entity", code: "anchoring.domain.unanchored_object" }],
  },
}
const artifacts = [
  { artifactId: "sample.Request.entity", payload: { extensions: { "norn.v2/1.0.0": { object: { implements: ["sample.RequestContract"] } } } } },
  { artifactId: "sample.RequestContract.entity", payload: { interface: { name: "sample.RequestContract" }, extensions: { "norn.v2/1.0.0": { synthesizedStub: true } } } },
]
const lines = [
  { code: "verification.analysis.advisory", message: "redTeam reported 1 readScopeBroaderThanWrite findings" },
  { code: "verification.analysis.advisory", message: "anchoring reported 1 findings findings" },
  { code: "verification.analysis.advisory", message: "another analyzer reported an unsupported result" },
]
assert.deepEqual(lines.map(advisorySummary), ["1 read permission is broader than write access.", "1 object needs a lineage review.",lines[2]!.message])
assert.equal(advisorySummary({code:lines[0]!.code,message:"anchoring reported 13 findings findings"}),"13 objects need a lineage review.")
assert.equal(advisorySummary({code:"other",message:lines[0]!.message}),lines[0]!.message)
const output = findings(report, artifacts, lines)
assert(output.some(line => line.includes("reviewer can read sample.Request")))
assert(output.some(line => line.includes("requested_by does not equal the acting subject's subject_id")))
assert(output.some(line => line.includes("No independent base artifacts were loaded")))
assert(output.some(line => line.includes("sample.RequestContract is a compiler-generated interface placeholder")))
assert(output.some(line => line.includes("Plan diagnostic (verification.analysis.advisory) · another analyzer reported an unsupported result")))
assert(!output.some(line => line.includes("readScopeBroaderThanWrite findings")))
assert(!output.some(line => line.includes("anchoring reported 1 findings findings")))

const mismatch = findings({ ...report, anchoring: { status: "complete", count: 2, findings: report.anchoring.findings } }, artifacts, [
  { code: "verification.analysis.advisory", message: "anchoring reported 2 findings findings" },
])
assert(mismatch.some(line => line.includes("counted 2 lineage findings but returned details for 1")))
assert(mismatch.some(line => line.includes("Plan diagnostic") && line.includes("anchoring reported 2 findings findings")))

const loadedBase = findings({ ...report, receipt: { artifactSet: { base: [{ artifactId: "sample.base.entity" }] } } }, artifacts, [])
assert(loadedBase.some(line => line.includes("against the loaded base artifacts")))

const unavailable = findings({ admitted: false, anchoring: { status: "unavailable", error: "analysis timed out", count: 0, findings: [] } }, [], [])
assert(unavailable.some(line => line.includes("analysis was unavailable (unavailable). analysis timed out")))

const empty = findings({ admitted: true, diagnostics: { diagnostics: [] } }, [], [])
assert.equal(empty.length, 1)
assert.match(empty[0]!, /admitted with no additional advisory details/)

const raw = findings({}, [], [{ code: "unknown.check", message: "reported 4 unknown findings" }])
assert(raw.some(line => line.includes("reported 4 unknown findings")))
process.stdout.write("Studio finding inspection checks passed.\n")
