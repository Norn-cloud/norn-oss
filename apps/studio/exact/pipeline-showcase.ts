import { areaText, english, type Say } from "./area-text.ts"
import type { messages } from "./pipeline-showcase-ar.ts"

type Message = keyof typeof messages
type Speak = Say<Message>
type Data = { data: string }
type Status = "passed" | "refused" | "quarantined" | "skipped"
type Code = string | ((say: Speak) => string)
type Facts = { explanation: Message, input: Code, rule: string, output: Code }
type StepSpec = Facts & { id: string, kind: Message, title: Message, icon: string, detail: Message | Data, note: Message | { untaken: Message }, latency: string, status?: Status }
type Outcome = Partial<Facts> & { status: Status, detail: Message | Data, note?: Message, violations?: number }
type ScenarioSpec = { id: string, label: Message, verdict: Message, tone: string, outcomes: Record<string, Outcome> }
type PipelineSpec = { id: string, label: Message, title: Message, subtitle: Message, branches: [Message, Message], steps: StepSpec[], scenarios: ScenarioSpec[] }

const data = (text: string): Data => ({ data: text })
const lines = (...parts: string[]) => parts.join("\n")
const unevaluated = (say: Speak) => lines(say("— not evaluated"), say("nothing written"))
const untaken = (branch: Message): Pick<StepSpec, "status" | "detail" | "note"> =>
  ({ status: "skipped", detail: "Untaken", note: { untaken: branch } })

const pipelines: PipelineSpec[] = [
  {
    id: "gold-clearing", label: "Gold Clearing", title: "Gold Trade-In Clearing",
    subtitle: "Operational workflow · Conservation & custody guard", branches: ["Pass", "Drift"],
    steps: [
      { id: "pos-trade-in", kind: "Trigger", title: "POS Trade-In", icon: "symbol:document", detail: data("LOT-402"), note: "LOT-402 · 21K lot received", latency: "4ms",
        explanation: "A cashier records a customer trade-in at the counter. The lot enters as an observation with its karat and declared fine weight, and fans out to two checks that run in parallel.",
        input: lines("lot: LOT-402", "karat: 21", "declared_fine_g: 48.200", "actor: cashier:nour"),
        rule: lines("require(lot.karat in [18, 21, 22, 24])", "require(lot.declared_fine_g > 0)"),
        output: lines("fact trade_in.received", "  lot = LOT-402", "  custody = store") },
      { id: "verify-assay", kind: "Extract", title: "Verify Assay", icon: "symbol:layers", detail: data("48.200 g"), note: "48.200 g fine Au measured", latency: "18ms",
        explanation: "The assay reading is matched against the declared weight, so the fine gold entering the workflow is a measured fact, not a claim.",
        input: lines("declared_fine_g: 48.200", "assay.method: xrf", "assay.fine_g: 48.200"),
        rule: "assert(assay.fine_g == lot.declared_fine_g)",
        output: lines("fact assay.verified", "  in_fine_g = 48.200") },
      { id: "custody-role", kind: "Policy", title: "Custody & Role", icon: "symbol:lock", detail: "Grant held", note: "Cashier role and store custody hold", latency: "2ms",
        explanation: "In parallel with the assay, the actor's role and the lot's custody are checked. Overrides and custody reveals need an explicit grant.",
        input: lines("actor.role: cashier", "lot.custody: store", "override.requested: false", "reveal.custody: false"),
        rule: lines("require(lot.custody == \"store\")", "require(actor.role in [\"cashier\", \"manager\"])", "require(!override.requested || actor.grant(\"override:clearing\"))", "require(!reveal.custody || actor.grant(\"reveal:custody\"))"),
        output: lines("4/4 conditions hold", "fact clearing.allowed") },
      { id: "law-gate", kind: "Guard", title: "Law Gate", icon: "symbol:filter", detail: data("0.000 g"), note: "0.000 g drift · conservation holds", latency: "1ms",
        explanation: "Both parallel checks merge here. Fine gold in must equal fine gold out; any drift, in either direction, sends the lot down the hold branch before anything is written.",
        input: lines("in_fine_g: 48.200", "out_fine_g: 48.200", "  melt_batch: 40.000", "  store_stock: 8.200"),
        rule: "assert(abs(in_fine_g - out_fine_g) == 0.000)",
        output: lines("drift_g = 0.000", "law conservation.fine_gold holds", "route → Pass") },
      { id: "commit-ledger", kind: "Commit", title: "Commit Ledger", icon: "symbol:checkmark", detail: "Pinned", note: "Receipt pinned", latency: "3ms",
        explanation: "The clearing is committed once, atomically, and a receipt pins the exact inputs, rules and result for later replay.",
        input: lines("command: clear_trade_in", "lot: LOT-402", "checks: 2 parallel + 1 law"),
        rule: "commit(ledger.clearing) with receipt",
        output: lines("receipt rcpt_402_a91c pinned", "ledger +48.200 g fine Au", "replayable: true") },
      { id: "hold-audit", kind: "Hold", title: "Hold & Audit", icon: "symbol:alert", ...untaken("Drift"), latency: "2ms",
        explanation: "Lots that fail the law or a role check are frozen here for an auditor. Nothing reaches the ledger from this branch.",
        input: "route: Drift",
        rule: "freeze(lot) and open(audit.case)",
        output: lines("lot frozen", "audit case opened") },
    ],
    scenarios: [
      { id: "valid", label: "Valid 21K lot", verdict: "Admitted · 0.000 g drift", tone: "emerald", outcomes: {} },
      { id: "drift", label: "Test +0.42 g drift", verdict: "Refused · Conservation violation (+0.420 g)", tone: "rose", outcomes: {
        "law-gate": { status: "refused", detail: data("+0.420 g"), note: "+0.420 g drift · conservation violated", violations: 1,
          explanation: "The outputs claim 0.420 g more fine gold than the assay measured. Gold cannot appear from nowhere, so the command is refused and routed to the hold branch.",
          input: lines("in_fine_g: 48.200", "out_fine_g: 48.620", "  melt_batch: 40.420", "  store_stock: 8.200"),
          output: lines("drift_g = +0.420", "violation conservation.fine_gold", "route → Drift · nothing written") },
        "commit-ledger": { status: "skipped", detail: "Blocked", note: "Commit blocked" },
        "hold-audit": { status: "quarantined", detail: "Lot frozen", note: "Lot frozen for assay review", violations: 1,
          explanation: "The refused lot is frozen and an audit case is opened so an assayer can re-weigh it. The ledger is untouched.",
          input: lines("route: Drift", "lot: LOT-402", "drift_g: +0.420"),
          output: lines("lot LOT-402 frozen", "audit case #A-118 opened", "awaiting assay review") },
      } },
      { id: "override", label: "Test cashier override", verdict: "Refused · Unauthorized role override", tone: "rose", outcomes: {
        "custody-role": { status: "refused", detail: "No grant", note: "Cashier lacks override & custody grant", violations: 2,
          explanation: "The cashier asks to override clearing and to reveal a marked custody field. Neither grant is held, so both conditions fail.",
          input: lines("actor.role: cashier", "lot.custody: store", "override.requested: true", "reveal.custody: true"),
          output: lines("2/4 conditions hold", "missing grant override:clearing", "missing grant reveal:custody", "command refused · nothing written") },
        "law-gate": { status: "skipped", detail: "Not run", note: "Not evaluated" },
        "commit-ledger": { status: "skipped", detail: "Blocked", note: "Commit blocked" },
        "hold-audit": { status: "refused", detail: "Logged", note: "Override logged & blocked", violations: 1,
          explanation: "The refused override is routed straight to audit. The attempt is logged against the cashier and the lot stays where it was.",
          input: lines("route: role refusal", "actor: cashier:nour", "requested: override:clearing"),
          output: lines("override attempt logged", "audit case #A-119 opened", "command refused · nothing written") },
      } },
    ],
  },
  {
    id: "pdf-invoice-pipeline", label: "PDF → Ledger", title: "PDF Invoice → Ledger Pipeline",
    subtitle: "Data pipeline · Provenance weave, quarantine & markings", branches: ["Admit", "Hold"],
    steps: [
      { id: "pdf-intake", kind: "Trigger", title: "PDF & Mail", icon: "symbol:mail", detail: data("INV-20418"), note: "INV-20418 · stored by SHA-256", latency: "6ms",
        explanation: "The invoice PDF arrives by mail and is stored by content hash, so every later fact can point back to the exact bytes it came from.",
        input: lines("mail: ap@supplier.example", "attachment: INV-20418.pdf", "bytes: 184 213"),
        rule: lines("require(mime == \"application/pdf\")", "store(bytes) by sha256"),
        output: lines("observation doc.received", "  sha256 = 9c1f…e7b2", "  pages = 2") },
      { id: "span-weave", kind: "Extract", title: "Span Weave", icon: "symbol:layers", detail: "5/6 fields", note: "5/6 fields · 2 marked", latency: "24ms",
        explanation: "Each extracted field keeps the page span it was read from. Bank and price fields are marked the moment they are read.",
        input: lines("doc: 9c1f…e7b2", "schema: invoice.v3 (6 fields)"),
        rule: lines("each field carries span(page, box)", "mark(account_last4, \"banking\")", "mark(unit_price, \"commercial\")"),
        output: lines("invoice_no = INV-20418  p1", "po_number = PO-7731  p1", "total = 12 480.00 EGP  p2", "unit_price = ▒▒▒  commercial", "account_last4 = ▒▒▒▒  banking", "tax_id = not found") },
      { id: "sha-dedup", kind: "Rule", title: "SHA-256 Dedup", icon: "symbol:search", detail: "No dupes", note: "0 duplicates · 0 schema drift", latency: "2ms",
        explanation: "In parallel with extraction, the content hash and row schema are checked. Duplicates are dropped and rows that do not fit the schema are held instead of guessed at.",
        input: lines("sha256: 9c1f…e7b2", "seen before: no", "columns seen: 6 (invoice.v3)"),
        rule: lines("require(sha256 not in lake.seen)", "require(columns == schema.columns)", "otherwise hold(quarantine)"),
        output: lines("duplicates = 0", "schema drift = 0", "row released") },
      { id: "marking-gate", kind: "Guard", title: "Marking Gate", icon: "symbol:lock", detail: "2 marked", note: "Banking + commercial markings kept", latency: "1ms",
        explanation: "Both branches merge here. Marked fields travel with their markings: an actor needs the matching grant to see them, and no export may carry them unmasked.",
        input: lines("actor: ap_clerk:salma", "grants: reveal:commercial", "export.target: ledger (internal)", "export.unmasked: false"),
        rule: "require(actor.grant(\"reveal:commercial\") && !export.unmasked)",
        output: lines("markings kept: banking, commercial", "account_last4 stays masked", "route → Admit") },
      { id: "commit-invoice", kind: "Commit", title: "Commit Invoice", icon: "symbol:checkmark", detail: "Pinned", note: "Ontology + ledger receipt pinned", latency: "4ms",
        explanation: "The invoice becomes an ontology object and a ledger entry in one commit. Each field keeps its link back to the PDF span.",
        input: lines("command: post_invoice", "invoice: INV-20418", "fields: 5 pinned, 1 absent"),
        rule: "commit(ontology.Invoice, ledger.payable) with receipt",
        output: lines("receipt rcpt_20418_3d7e pinned", "payable +12 480.00 EGP", "5/6 fields traceable to source") },
      { id: "quarantine", kind: "Hold", title: "Quarantine", icon: "symbol:alert", ...untaken("Hold"), latency: "2ms",
        explanation: "Rows that drift from the schema or break a marking are held here for a person. Nothing reaches the ontology from this branch.",
        input: "route: Hold",
        rule: "hold(row) in quarantine.queue",
        output: lines("row held", "review ticket opened") },
    ],
    scenarios: [
      { id: "matched", label: "Matched PDF invoice", verdict: "Admitted · 5/6 fields pinned", tone: "emerald", outcomes: {} },
      { id: "quarantine", label: "Schema drift held", verdict: "Quarantined · Held before ontology commit", tone: "amber", outcomes: {
        "sha-dedup": { status: "quarantined", detail: "Col drift", note: "Column drift on tax_code_v2", violations: 1,
          explanation: "The supplier added a tax_code_v2 column that the invoice schema does not know. The row is held for mapping review instead of being guessed at.",
          input: lines("sha256: 4b07…91ad", "seen before: no", "columns seen: 7 (+tax_code_v2)"),
          output: lines("schema drift = 1 column", "unknown column tax_code_v2", "row held · quarantine queue #118") },
        "marking-gate": { status: "skipped", detail: "Not run", note: "Not evaluated" },
        "commit-invoice": { status: "skipped", detail: "Blocked", note: "Commit blocked" },
        "quarantine": { status: "quarantined", detail: "Held", note: "Held for mapping review", violations: 1,
          explanation: "The drifted row waits in the quarantine queue until someone maps the new column. The ontology stays unchanged.",
          input: lines("route: schema drift", "row: INV-20418", "column: tax_code_v2"),
          output: lines("queue #118 · 1 row", "mapping review requested", "nothing written to ontology") },
      } },
      { id: "unmarked-export", label: "Unmarked export blocked", verdict: "Refused · Marked field leak prevented", tone: "rose", outcomes: {
        "marking-gate": { status: "refused", detail: "Leak", note: "Marked field account_last4 blocked", violations: 1,
          explanation: "The export asks to send the bank account digits unmasked to an outside system. The banking marking forbids that, so it is refused and routed to quarantine.",
          input: lines("actor: ap_clerk:salma", "grants: reveal:commercial", "export.target: supplier portal (external)", "export.unmasked: true"),
          output: lines("violation marking.banking", "field account_last4 blocked", "route → Hold · nothing sent") },
        "commit-invoice": { status: "skipped", detail: "Blocked", note: "Commit blocked" },
        "quarantine": { status: "refused", detail: "Logged", note: "Leak blocked · audit logged", violations: 1,
          explanation: "The blocked export is recorded with the actor, target and field, so the attempted leak is auditable.",
          input: lines("route: marking refusal", "field: account_last4", "target: supplier portal"),
          output: lines("export refused · nothing sent", "audit entry logged", "account_last4 stays masked") },
      } },
    ],
  },
  {
    id: "credit-reconciliation", label: "Credit Recon", title: "Credit Facility Reconciliation",
    subtitle: "Dual-control pipeline · Variance law & receipt pinning", branches: ["Pass", "Review"],
    steps: [
      { id: "gl-feed", kind: "Trigger", title: "GL & Bank Feed", icon: "symbol:document", detail: data("FAC-0192"), note: "BEL-GL-005 / 006 · statement 2026-11", latency: "5ms",
        explanation: "General ledger postings and the bank statement for the same facility arrive as two timestamped feeds and fan out to two parallel checks.",
        input: lines("gl: BEL-GL-005, BEL-GL-006", "bank: statement 2026-11", "facility: FAC-0192"),
        rule: lines("require(feed.period == bank.period)", "require(feed.facility == bank.facility)"),
        output: lines("observation gl.postings (2)", "observation bank.lines (2)") },
      { id: "normalize-ngn", kind: "Extract", title: "Normalize NGN", icon: "symbol:layers", detail: "Kobo scale", note: "NGN at exact kobo scale", latency: "3ms",
        explanation: "Amounts are converted to exact integers at the currency's scale. No floating point touches money.",
        input: lines("gl: 1 250 000.00 NGN", "bank: 1 250 000.00 NGN", "scale: 2"),
        rule: lines("amount = units * 10^scale", "require(currency == \"NGN\")"),
        output: lines("gl_ngn = 125000000 (kobo)", "bank_ngn = 125000000 (kobo)") },
      { id: "exposure-policy", kind: "Policy", title: "Exposure Policy", icon: "symbol:lock", detail: "In limit", note: "Exposure within facility limit", latency: "2ms",
        explanation: "In parallel, the facility's drawn exposure is checked against its approved limit, so a reconciliation never hides an over-limit draw.",
        input: lines("facility: FAC-0192", "drawn: 1 250 000.00 NGN", "limit: 2 000 000.00 NGN"),
        rule: "require(drawn <= facility.limit)",
        output: lines("utilisation = 62.5%", "fact exposure.within_limit") },
      { id: "variance-gate", kind: "Guard", title: "Variance Gate", icon: "symbol:filter", detail: data("0.00 NGN"), note: "0.00 NGN variance", latency: "1ms",
        explanation: "Both checks merge here. The ledger and the bank must agree to the last kobo; a difference is never rounded away but routed to an independent review.",
        input: lines("gl_ngn: 1 250 000.00", "bank_ngn: 1 250 000.00"),
        rule: "assert(abs(gl_ngn - bank_ngn) == 0.00 || review.accepted)",
        output: lines("variance = 0.00 NGN", "law reconciliation.variance holds", "route → Pass") },
      { id: "pin-receipt", kind: "Commit", title: "Pin Receipt", icon: "symbol:checkmark", detail: "Pinned", note: "Immutable receipt pinned", latency: "3ms",
        explanation: "The reconciliation is committed with a receipt that pins both feeds, the law result and who reviewed it.",
        input: lines("command: reconcile_facility", "facility: FAC-0192", "period: 2026-11"),
        rule: "commit(ledger.reconciliation) with receipt",
        output: lines("receipt rcpt_0192_b44f pinned", "variance 0.00 NGN", "history is append-only") },
      { id: "dual-review", kind: "Review", title: "Dual Review", icon: "symbol:timer", ...untaken("Review"), latency: "2ms",
        explanation: "Variances wait here for an independent reviewer. The person who proposes a reconciliation can never be the one who approves it.",
        input: "route: Review",
        rule: "assert(reviewer.id != proposer.id && reviewer.role == \"credit_reviewer\")",
        output: lines("no variance to review") },
    ],
    scenarios: [
      { id: "balanced", label: "Balanced posting", verdict: "Admitted · 0.00 NGN variance", tone: "emerald", outcomes: {} },
      { id: "variance", label: "NGN 0.03 variance", verdict: "Admitted via Review · Variance receipt pinned", tone: "indigo", outcomes: {
        "normalize-ngn": { status: "passed", detail: "Kobo scale",
          input: lines("gl: 1 250 000.00 NGN", "bank: 1 249 999.97 NGN", "scale: 2"),
          output: lines("gl_ngn = 125000000 (kobo)", "bank_ngn = 124999997 (kobo)") },
        "variance-gate": { status: "quarantined", detail: data("NGN 0.03"), note: "NGN 0.03 difference routed to review", violations: 1,
          explanation: "The feeds differ by three kobo. The law does not hold on its own, so the posting is routed to an independent reviewer.",
          input: lines("gl_ngn: 1 250 000.00", "bank_ngn: 1 249 999.97"),
          output: lines("variance = 0.03 NGN", "route → Review", "awaiting review.accepted") },
        "dual-review": { status: "passed", detail: "Accepted", note: "Independent reviewer accepted",
          input: lines("proposer: analyst:tunde", "reviewer: credit_reviewer:amaka", "note: bank rounding on FX leg"),
          output: lines("two distinct actors", "review.accepted = true", "note attached to receipt") },
        "pin-receipt": { status: "passed", detail: "Pinned", note: "Variance receipt pinned",
          output: lines("receipt rcpt_0192_c81a pinned", "variance 0.03 NGN · accepted by amaka", "history is append-only") },
      } },
      { id: "self-review", label: "Self-review blocked", verdict: "Refused · Dual-control violation", tone: "rose", outcomes: {
        "normalize-ngn": { status: "passed", detail: "Kobo scale",
          input: lines("gl: 1 250 000.00 NGN", "bank: 1 249 999.97 NGN", "scale: 2"),
          output: lines("gl_ngn = 125000000 (kobo)", "bank_ngn = 124999997 (kobo)") },
        "variance-gate": { status: "quarantined", detail: data("NGN 0.03"), note: "NGN 0.03 difference routed to review", violations: 1,
          explanation: "The feeds differ by three kobo. The law does not hold on its own, so the posting is routed to an independent reviewer.",
          input: lines("gl_ngn: 1 250 000.00", "bank_ngn: 1 249 999.97"),
          output: lines("variance = 0.03 NGN", "route → Review", "awaiting review.accepted") },
        "pin-receipt": { status: "skipped", detail: "Blocked", note: "Commit blocked",
          explanation: "The receipt waits for an independent acceptance. Dual review refused it, so nothing is pinned.",
          input: say => say("— not received (refused at {step})", { step: "dual-review" }), output: unevaluated },
        "dual-review": { status: "refused", detail: "Self-review", note: "Proposer cannot approve own check", violations: 1,
          explanation: "The analyst who proposed the reconciliation tries to accept the variance themselves. Dual control refuses it.",
          input: lines("proposer: analyst:tunde", "reviewer: analyst:tunde"),
          output: lines("violation control.dual_review", "reviewer.id == proposer.id", "command refused · nothing written") },
      } },
    ],
  },
]

const statusLabel: Record<Status, Message> = { passed: "Passed", refused: "Refused", quarantined: "Quarantined", skipped: "Skipped" }
const statusTone: Record<Status, string> = { passed: "emerald", refused: "rose", quarantined: "amber", skipped: "neutral" }

const canvas = { width: 588, height: 274 }
const node = { width: 114, height: 78 }
const columns = [7, 149, 291, 467]
const rows = { top: 22, middle: 98, bottom: 174 }
const slots = [[0, rows.middle], [1, rows.top], [1, rows.bottom], [2, rows.middle], [3, rows.top], [3, rows.bottom]] as const
const links = [[0, 1], [0, 2], [1, 3], [2, 3], [3, 4], [3, 5]] as const
const grid = { step: 24, offset: 12 }
const axis = (length: number) => Array.from({ length: Math.floor((length - 2 * grid.offset) / grid.step) + 1 }, (_, i) => grid.offset + i * grid.step)
const gridX = axis(canvas.width), gridY = axis(canvas.height)

function connector(from: { x: number, y: number }, to: { x: number, y: number }, mirrored: boolean) {
  const startX = mirrored ? from.x : from.x + node.width, startY = from.y + node.height / 2
  const endX = mirrored ? to.x + node.width : to.x, endY = to.y + node.height / 2
  const mx = Math.round((startX + endX) / 2)
  return {
    d: `M${startX} ${startY} C${mx} ${startY}, ${mx} ${endY}, ${endX} ${endY}`,
    arrow: mirrored ? `M${endX + 4} ${endY} l6 -3.5 v7 z` : `M${endX - 4} ${endY} l-6 -3.5 v7 z`, startX, startY, endX, endY,
    labelX: Math.min(startX, endX) + 3, labelY: Math.round((startY + endY) / 2 - 9.5), labelWidth: Math.abs(endX - startX) - 6,
  }
}

export async function showPipeline(pipelineId: string, scenarioId: string, stepId: string, language: string) {
  return pipelineShowcase(pipelineId, scenarioId, stepId, await areaText<Message>(language, () => import("./pipeline-showcase-ar.ts")))
}

export function pipelineShowcase(pipelineId: string, scenarioId: string, stepId: string, say: Speak = english) {
  const mirrored = say !== english
  const shown = (text: Message | Data) => typeof text === "string" ? say(text) : mirrored ? "\u2066" + text.data + "\u2069" : text.data
  const code = (text: Code) => typeof text === "string" ? text : text(say)
  const pipeline = pipelines.find(item => item.id === pipelineId) ?? pipelines[0]!
  const scenario = pipeline.scenarios.find(item => item.id === scenarioId) ?? pipeline.scenarios[0]!
  const statusOf = (step: StepSpec): Status => scenario.outcomes[step.id]?.status ?? step.status ?? "passed"
  const upstream = (index: number): number[] =>
    links.filter(([, to]) => to === index).flatMap(([from]) => [...upstream(from), from])
  const resolved = pipeline.steps.map((step, index) => {
    const outcome = scenario.outcomes[step.id]
    const status = statusOf(step)
    const blocker = upstream(index).map(i => pipeline.steps[i]!).find(prior => ["refused", "quarantined"].includes(statusOf(prior)))
    const held = status !== "skipped" ? {}
      : blocker
        ? { explanation: say("This step did not run. {step} stopped the command first, so there is nothing to evaluate here.", { step: say(blocker.title) }),
            input: say("— not received (stopped at {step})", { step: blocker.id }), output: unevaluated(say) }
        : { explanation: say("This branch was not taken. {step} routed the run down the {branch} branch.", { step: say(pipeline.steps[3]!.title), branch: say(pipeline.branches[0]) }),
            input: say("— not received (route → {branch})", { branch: say(pipeline.branches[0]) }), output: unevaluated(say) }
    const note = outcome?.note ?? step.note
    return {
      id: step.id, icon: step.icon, gate: step.kind === "Guard", kind: say(step.kind), title: say(step.title), rule: step.rule, status, index,
      statusLabel: say(statusLabel[status]),
      explanation: outcome?.explanation ? say(outcome.explanation) : held.explanation ?? say(step.explanation),
      input: outcome?.input ? code(outcome.input) : held.input ?? code(step.input),
      output: outcome?.output ? code(outcome.output) : held.output ?? code(step.output),
      detail: shown(outcome?.detail ?? step.detail),
      note: typeof note === "string" ? say(note) : say("{branch} branch not taken", { branch: say(note.untaken) }),
      latency: status === "skipped" ? "—" : step.latency,
      violations: outcome?.violations ?? 0,
    }
  })
  const fallback = resolved.find(step => step.status === "refused") ?? resolved.find(step => step.status === "quarantined")
    ?? resolved.find(step => step.gate) ?? resolved[0]!
  const selected = resolved.find(step => step.id === stepId) ?? fallback
  const next = resolved[(selected.index + 1) % resolved.length]!
  const steps = resolved.map(step => ({
    id: step.id, index: step.index + 1, kind: step.kind, title: step.title, icon: step.icon, detail: step.detail, latency: step.latency,
    status: step.status, statusLabel: step.statusLabel, tone: statusTone[step.status],
    selected: step.id === selected.id, x: mirrored ? canvas.width - node.width - columns[slots[step.index]![0]]! : columns[slots[step.index]![0]]!, y: slots[step.index]![1], width: node.width, height: node.height,
    ariaLabel: say("Step {step} of {count}: {title} · {status} · {note}", { step: String(step.index + 1), count: String(resolved.length), title: step.title, status: step.statusLabel, note: step.note }),
  }))
  const edges = links.map(([from, to]) => {
    const target = steps[to]!, active = target.status !== "skipped"
    return {
      id: `${steps[from]!.id}/${target.id}`, tone: active ? target.tone : "neutral", active,
      label: from === 3 ? say(pipeline.branches[to - 4]!) : "", ...connector(steps[from]!, target, mirrored),
    }
  }).sort((a, b) => Number(a.active) - Number(b.active))
  return {
    pipelineId: pipeline.id, title: say(pipeline.title), subtitle: say(pipeline.subtitle),
    caption: say("Click any node to inspect inputs, rules, and output facts."),
    scenarioId: scenario.id, stepId: selected.id, nextStepId: next.id,
    pagerLabel: say("Step {step}/{count} →", { step: String(selected.index + 1), count: String(resolved.length) }),
    width: canvas.width, height: canvas.height, gridX, gridY,
    pipelines: pipelines.map(item => ({ id: item.id, label: say(item.label), selected: item.id === pipeline.id })),
    scenarios: pipeline.scenarios.map(item => ({ id: item.id, label: say(item.label), selected: item.id === scenario.id })),
    verdict: { label: say(scenario.verdict), tone: scenario.tone },
    steps, edges,
    inspector: {
      stepId: selected.id, meta: say("Step {step} · {kind}", { step: String(selected.index + 1), kind: selected.kind }), title: selected.title, note: selected.note,
      status: selected.status, statusLabel: selected.statusLabel, tone: statusTone[selected.status],
      explanation: selected.explanation, input: selected.input, rule: selected.rule, output: selected.output,
      violations: selected.violations,
    },
  }
}
