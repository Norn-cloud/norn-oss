import { caseObject, caseView, correctCase, decideCase, openCase } from "../exact/review-binding.ts"

const text = (maxBytes:number) => ({kind:"text",maxBytes})
export const org = "org-test"
export const env = "env-test"
export const scope = { orgId: org, environmentId: env }
export const ref = { kind: "text", maxBytes: 120 }
const digest = { kind: "text", maxBytes: 71 }
export const int = (lo: number, hi: number) => ({ kind: "int", lo, hi })
const option = (inner: object) => ({ kind: "option", inner })
const page = int(1, 999999)
const minor = int(0, 1000000000000)
const counted = int(0, 1000000)
const pair = { kind: "record", members: { page, line: page, duplicate_page: page, duplicate_line: page } }
const commonInput = {
  case_ref: ref, currency: { kind: "currency" }, duplicate_line: option(page), duplicate_page: option(page),
  line: page, line_total_minor: minor, observed_rows: int(1, 1000000), outstanding_signal_count: counted,
  page, page_digests: { kind: "list", elem: digest, maxLen: 100 },
  page_printed_totals_minor: { kind: "list", elem: minor, maxLen: 100 }, printed_total_minor: minor,
  receipt_digest: digest, receipt_schema: ref, redacted_source_key: ref,
  repeated_pairs: { kind: "list", elem: pair, maxLen: 100 }, repeated_printed_total_minor: option(minor),
  repeated_rows: counted, report_digest: digest, report_schema: ref,
  source_evidence_key: ref, source_receipt_ref: ref, window_complete: { kind: "bool" },
}
export const grants = {
  report_reconciliation_opener: [openCase, correctCase],
  report_reconciliation_reviewer: [decideCase],
}
type FixtureDefinition = {
  scope: typeof scope
  ext: {
    access?: object
    action?: {access:string; contract:{actionId:string;bindings:object[]};inputSchema:object}
    makerChecker?: object[]
  }
}

export const policyDefinition = (): FixtureDefinition => ({ scope, ext: { access: {
  policyId: "report_reconciliation.access", grants,
  separationOfDuties: [{ action: decideCase, actorFields: ["opened_by"], binding: "report_case",
    kind: "independentActor", resourceType: caseObject }],
} } })

function actionDefinition(id: string, bindings: object[], inputSchema: object): FixtureDefinition {
  return { scope, ext: {
    action: { access: "report_reconciliation.access", contract: { actionId: id, bindings }, inputSchema },
    ...(id === decideCase ? { makerChecker: [{ binding: "report_case", requesterField: "opened_by" }] } : {}),
  } }
}

export const pin = (name: string, objectType = caseObject) => ({ mode: "pin", name, objectType })
const produce = (name: string, objectType = caseObject) => ({ mode: "produce", name, objectType })
const openDefinition = () => actionDefinition(openCase, [produce("report_case")], { ...commonInput, id: ref })
export const decisionDefinition = () => actionDefinition(decideCase, [pin("report_case")], {
  decision: { kind: "enum", values: ["confirmed", "correction_requested"] },
  expected_id: ref, expected_report_digest: digest, expected_revision: int(1, 1000000),
  reason: { kind: "text", maxBytes: 500 },
})
const correctionDefinition = () => actionDefinition(correctCase, [pin("prior_case"), produce("revised_case"),
  produce("revision_link", "report_reconciliation.RevisionLink")], {
  ...commonInput, expected_report_digest: digest, id: ref, previous_revision: int(1, 1000000), revision_link_id: ref,
})
export function definitions(): FixtureDefinition[] { return [policyDefinition(), openDefinition(), decisionDefinition(), correctionDefinition()] }

export const schemas: Record<string, [{kind:string;[key:string]:unknown}, boolean?]> = {
  id: [text(120)], case_ref: [text(120)], revision: [int(1, 1000000)],
  currency: [{ kind: "currency" }], status: [{ kind: "enum", values: ["confirmed", "correction_requested", "pending"] }],
  opened_by: [text(256)], decision_by: [text(256)], decision_reason: [text(500)],
  source_receipt_ref: [text(120)], source_evidence_key: [text(120)], report_schema: [text(120)],
  receipt_schema: [text(120)], report_digest: [text(71)], receipt_digest: [text(71)],
  observed_rows: [int(1, 1000000)], page: [page], line: [page],
  redacted_source_key: [text(120)], printed_total_minor: [minor],
  repeated_printed_total_minor: [minor, true], line_total_minor: [minor],
  difference_minor: [int(-1000000000000, 1000000000000)], window_complete: [{ kind: "bool" }],
  repeated_rows: [counted], duplicate_signal: [{ kind: "bool" }], duplicate_page: [page, true],
  duplicate_line: [page, true], outstanding_signal_count: [counted],
}

export function reportCatalog(scope:{orgId:string;environmentId:string}, generic:{from:string}, bound = true) {
  const view = {
    viewId:caseView, from:caseObject, defaultLimit:100, maxLimit:100, access:"report_reconciliation.access",
    orderBy:[{column:"case_ref",direction:"asc"},{column:"revision",direction:"desc"}],
    select:Object.entries(schemas).map(([name,[schema,nullable]]) => ({
      name, ty:nullable ? option(schema) : schema, value:{kind:"field",path:{property:name}},
    })),
  }
  const artifact = (ext:object, name?:string) => ({lifecycle:"active",scope,payload:{
    ...(name ? {objectType:{name}} : {}),extensions:{"norn.v2/1.0.0":ext},
  }})
  return {version:3,receiptSha256:"c".repeat(64),admitted:true,artifacts:[
    ...[view,generic].map(v=>artifact({object:{name:v.from},views:[v]},v.from)),
    ...(bound ? definitions().map(d=>artifact(d.ext)) : []),
  ]}
}
