import assert from "node:assert/strict"
import type { login } from "./check-studio-authoring.ts"
import { buildQualityWorkflow } from "./check-studio-actions.ts"
import type { ProofOutcome } from "./security-proof.ts"

type Session = Awaited<ReturnType<typeof login>>
type Reply = { status: number; data: Record<string, unknown> }

const app = "domain/quality"
const scope = "?orgId=company&environmentId=dev"
const actions = ["quality.open", "quality.review", "quality.close"] as const

async function host(user: Session) {
  const me = await user.me()
  const headers = { "x-norn-session": me.sessionPin, "x-norn-revision": me.revision }
  const call = async (method: "GET" | "POST", path: string, body?: unknown): Promise<Reply> => {
    const response = await user.send("/api/host" + path + scope, { method, headers, ...(body === undefined ? {} : { body: JSON.stringify(body) }) })
    const text = await response.text()
    let data: Record<string, unknown> = {}
    try { data = JSON.parse(text) } catch { data = { text } }
    return { status: response.status, data }
  }
  const act = (action: string, ids: Record<string, string>, input: Record<string, unknown> = {}) =>
    call("POST", "/v2/actions/" + action, { ids, input, idempotencyKey: crypto.randomUUID() })
  const read = (id: string) => call("GET", "/v1/objects/quality.Inspection/" + id)
  return { act, read }
}

const cellRefused = (reply: Reply) => reply.status === 403 && JSON.stringify(reply.data).includes('"code":"action.permission_denied"')
const gatewayRefused = (reply: Reply) => reply.status === 403 && JSON.stringify(reply.data) === '{"text":""}'
const refused = (reply: Reply) => cellRefused(reply) || gatewayRefused(reply)
const brief = (reply: Reply) => reply.status + " " + JSON.stringify(reply.data).slice(0, 160)

async function publish(alex: Session) {
  await alex.run("releases", "@", "review", {}, "")
  const review = await alex.get("releases", "@", "")
  const widening = review.fields.some(field => field.key === "widening")
  return alex.submit(review, "publish", widening ? { widening: "confirm" } : {})
}

export async function typedSecurityProof(users: { alex: Session; sam: Session; kim: Session; pat: Session; jo: Session }): Promise<ProofOutcome[]> {
  const { alex, sam, kim, pat, jo } = users
  await buildQualityWorkflow(alex)
  await alex.run("ontology", "quality/object/Inspection/field/+", "add", { name: "opened_by", kind: "text" }, "")
  const declare = (item: string, values: Record<string, string>, command = "save") => alex.run("declarations", "quality/" + item, command, values, "")
  await alex.run("ontology", "quality/object/Inspection/field/+", "add", { name: "remark", kind: "text" }, "")
  await declare("action/open/writes/+", { target: "inspection.remark", value: "actor" })
  await declare("action/+", { id: "annotate", label: "" })
  await declare("action/annotate/bindings/+", { name: "inspection", object: "Inspection", mode: "pin" })
  await declare("action/annotate/inputs/+", { name: "remark", type: "Inspection.remark" })
  await declare("action/annotate/writes/+", { target: "inspection.remark", value: "input.remark" })
  await alex.run("declarations", "quality/action/open/writes/+", "save", { target: "inspection.opened_by", value: "actor" }, "")
  const security = (item: string, command: string, values: Record<string, string> = {}) => alex.run("security", item, command, values, app)
  for (const [label, key] of [["Inspector", "inspector"], ["Auditor", "auditor"], ["Opener", "opener"]] as const)
    await security("+role", "create-role", { label, key })
  await security("@", "add-access-policy")
  await alex.run("markings", "+", "save", { label: "Remark", key: "remark_mark", "field:Inspection:remark": "yes", "outcome:quality.annotate": "yes" }, app)
  await security("policy:reader", "save", { "act:inspector:quality.review": "yes", "act:opener:quality.open": "yes", "act:inspector:quality.open": "yes", "act:inspector:quality.annotate": "yes",
    "reveal:inspector:remark_mark": "yes" })
  await security("+policy", "create-policy", { label: "Audit", key: "audit", reader: "auditor" })
  await alex.run("separation", "+", "choose", { action: "quality.review" }, app)
  await alex.run("separation", "new:quality.review", "save", { rule: "makerChecker", field: "opened_by" }, app)
  await alex.run("separation", "+", "choose", { action: "quality.close" }, app)
  await alex.run("separation", "new:quality.close", "save", { rule: "independentActor", field: "opened_by" }, app)
  const domainRoles = async () => (await alex.get("ontology", "quality", "")).fields.find(field => field.key === "readerRoles")?.value ?? ""
  await security("+role", "create-role", { label: "Visitor", key: "visitor" })
  await alex.run("ontology", "quality", "save", { readerRoles: "company_register_editor,visitor" }, "")
  const before = await domainRoles()
  await security("role:visitor", "delete-role")
  const after = await domainRoles()
  const undeclared = await alex.run("ontology", "quality", "save", { readerRoles: "company_register_editor,shadow_admin" }, "").then(() => "accepted", (error: Error) => error.message)
  for (const [user, duty] of [["sam", "company_register_editor"], ["kim", "inspector"], ["pat", "auditor"], ["jo", "opener"]] as const)
    await alex.run("people", "+", "save", { user, duty }, "register")
  const matrix = (await alex.get("security", "@", app)).matrices[0]
  assert(matrix, "the policies page shows the access matrix")
  const shown = (roles: readonly string[]) => new Set(matrix.rows.filter(row => roles.includes(row.id.slice(5)))
    .flatMap(row => row.cells.filter(cell => cell.state !== "none").map(cell => cell.id)))
  const published = await publish(alex)
  assert(published.message?.includes("is live"), published.message)

  const people = { sam: { session: sam, roles: ["company_register_editor"] }, kim: { session: kim, roles: ["inspector"] }, pat: { session: pat, roles: ["auditor"] }, jo: { session: jo, roles: ["opener"] } }
  const outcomes: ProofOutcome[] = []
  outcomes.push({ id: "role-removed", label: "Deleting a role removes it from the domain's members", passed: before.includes("visitor") && !after.includes("visitor"),
    detail: "before " + before + " · after " + after })
  outcomes.push({ id: "undeclared-role", label: "A role key that is not a declared role is refused", passed: /shadow_admin, which is not a declared role/.test(undeclared), detail: undeclared.slice(-160) })
  const hosts = Object.fromEntries(await Promise.all(Object.entries(people).map(async ([name, person]) => [name, await host(person.session)] as const)))
  const opened = await hosts.sam!.act("quality.open", { inspection: "i-sam" }, { score: 80 })
  assert.equal(opened.status, 200, brief(opened))
  const openedByKim = await hosts.kim!.act("quality.open", { inspection: "i-kim" }, { score: 80 })
  assert.equal(openedByKim.status, 200, brief(openedByKim))

  const mismatches: string[] = [], layers: string[] = []
  for (const [name, person] of Object.entries(people)) {
    const visible = shown(person.roles)
    for (const action of actions) {
      const target = "probe-" + name + "-" + action.split(".")[1]
      const seeder = name === "sam" ? "kim" : "sam", reviewer = seeder === "kim" ? "sam" : "kim"
      if (action !== "quality.open") {
        const seeded = await hosts[seeder]!.act("quality.open", { inspection: target }, { score: 80 })
        assert.equal(seeded.status, 200, brief(seeded))
      }
      if (action === "quality.close") {
        const reviewed = await hosts[reviewer]!.act("quality.review", { inspection: target, finding: target + "-f" })
        assert.equal(reviewed.status, 200, brief(reviewed))
      }
      const ids = action === "quality.review" ? { inspection: target, finding: target + "-f2" } : { inspection: target }
      const reply = await hosts[name]!.act(action, ids, action === "quality.open" ? { score: 80 } : {})
      const allowed = visible.has(action)
      if (!allowed && refused(reply)) layers.push(name + " " + action.split(".")[1] + " " + (cellRefused(reply) ? "cell" : "gateway"))
      if (allowed ? reply.status !== 200 : !refused(reply)) mismatches.push(name + " " + action + " shown " + (allowed ? "granted" : "not granted") + " · " + brief(reply))
    }
  }
  outcomes.push({ id: "matrix-truth", label: "Every action the matrix shows is admitted, every other is refused with 403", passed: !mismatches.length,
    detail: mismatches.join(" | ") || "sam (member), kim (inspector), pat (auditor), jo (opener) × open, review, close match the matrix · " + layers.join(", ") })

  const auditorRead = await hosts.pat!.read("i-sam")
  const auditorActs = await Promise.all(actions.map(action => hosts.pat!.act(action, action === "quality.review" ? { inspection: "i-sam", finding: "f-pat" } : { inspection: action === "quality.open" ? "i-pat" : "i-sam" },
    action === "quality.open" ? { score: 80 } : {})))
  outcomes.push({ id: "reader-reads", label: "A person holding only a reader role of a policy no action uses reads and runs nothing",
    passed: auditorRead.status === 200 && auditorActs.every(refused) && !actions.some(action => shown(["auditor"]).has(action)),
    detail: "pat (auditor only) read " + auditorRead.status + " · " + auditorActs.map(brief).join(" · ") })

  const memberMaker = await hosts.sam!.act("quality.review", { inspection: "i-sam", finding: "f-sam" })
  const inspectorMaker = await hosts.kim!.act("quality.review", { inspection: "i-kim", finding: "f-kim" })
  const checker = await hosts.kim!.act("quality.review", { inspection: "i-sam", finding: "f-sam-2" })
  const uncleared = await hosts.sam!.act("quality.annotate", { inspection: "i-kim" }, { remark: "first" })
  const cleared = await hosts.kim!.act("quality.annotate", { inspection: "i-kim" }, { remark: "second" })
  outcomes.push({ id: "confidential-outcome", label: "A caller without the reveal grant gets an opaque receipt for a confidential typed outcome; a cleared caller gets the outcome",
    passed: uncleared.status === 200 && uncleared.data.output === null && typeof uncleared.data.receiptHash === "string" && cleared.status === 200 && cleared.data.output !== null,
    detail: "sam (no reveal) " + brief(uncleared) + " · kim (reveals Remark) " + brief(cleared) })
  outcomes.push({ id: "maker-refused", label: "The maker is refused review through every role that can run it", passed: refused(memberMaker) && refused(inspectorMaker) && checker.status === 200,
    detail: "sam as member " + brief(memberMaker) + " · kim as inspector " + brief(inspectorMaker) + " · kim on sam's " + checker.status })
  const livePolicy = await security("policy:audit", "delete").then(() => "deleted", (error: Error) => error.message)
  outcomes.push({ id: "live-policy-kept", label: "A published policy cannot be deleted, because the cell keeps every installed policy",
    passed: livePolicy.includes("Policy Audit is live, and the cell keeps every installed policy."), detail: livePolicy.slice(-160) })
  await alex.run("ontology", "+", "save", { namespace: "archive", access: "__new__", accessId: "desk" }, "")
  await alex.run("ontology", "archive/object/+", "save", { name: "Box" }, "")
  await alex.run("security", "@", "add-access-policy", {}, "domain/archive")
  const empty = await Promise.all([alex.get("separation", "+", "domain/archive"), alex.get("security", "policy:desk", "domain/archive")]).then(() => "opened", (error: Error) => error.message)
  outcomes.push({ id: "no-actions", label: "Separation and policy pages open on a domain without actions", passed: empty === "opened", detail: empty.slice(0, 160) })
  return outcomes
}
