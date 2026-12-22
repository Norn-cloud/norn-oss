import { test } from "bun:test"
import { deepStrictEqual, ok, rejects } from "node:assert/strict"
import { cashCount } from "../exact/cash-count.ts"
import { workspace, workspacePin } from "../exact/dashboard.ts"
import { memberModel } from "../exact/generated-model.ts"
import { loadQueue, showProtected } from "../exact/work-actions.ts"
import { generatedAdapter } from "../exact/work-generated.ts"
import type { CellRow, WorkContext } from "../exact/work-items.ts"
import { bindCommand, type WorkPage } from "../exact/work-pages.ts"
import { hideProtected, workSession, type Send } from "../exact/work-session.ts"
import { studioSession } from "../scripts/studio-session.ts"
import { installedView } from "../scripts/view-access.ts"
import { cellWrites } from "../scripts/work-reveals.ts"
import { withStudioTools } from "../worker/studio-mcp.ts"
import { agentDefinition } from "../scripts/agent-admission.ts"
import { Arbitrary, between, checkProperty, constantFrom, Effect, literals } from "../../../tools/norn-ts/test/property.ts"

const law = <A>(name: string, inputs: Arbitrary.Arbitrary<A>, holds: (value: A) => void | Promise<void>, runs = 200) =>
  test(name, () => Effect.runPromise(checkProperty(name, inputs, value => Effect.promise(async () => holds(value)), { runs })), 60_000)

const roles = ["clerk", "lead", "auditor"]
const flag = literals([true, false])
const some = Arbitrary.map(Arbitrary.array(flag, { minLength: 3, maxLength: 3 }), kept => roles.filter((_, i) => kept[i]))
const least = Arbitrary.map(Arbitrary.all({ first: constantFrom(roles), rest: some }), ({ first, rest }) => [...new Set([first, ...rest])])
const meets = (left: readonly string[], right: readonly string[]) => left.some(role => right.includes(role))
const ext = (value: Record<string, unknown>) => ({ extensions: { "norn.v2/1.0.0": value } })
const text = { kind: "text", maxBytes: 64 }

const shop = (made: { approve: readonly string[]; ship: readonly string[]; read: readonly string[]; reveal: readonly string[] }) => [
  { kind: "entity", artifactId: "shop.Order.entity", payload: ext({ object: { name: "shop.Order", unique: [["code"]],
    properties: { code: { type: text }, created_by: { type: text }, note: { type: text, markings: ["shop.private"] } } } }) },
  { kind: "entity", artifactId: "shop.Parcel.entity", payload: ext({ object: { name: "shop.Parcel", unique: [["code"]], properties: { code: { type: text } } } }) },
  ...["approve", "ship"].map(name => ({ kind: "action", artifactId: "shop." + name + ".action", payload: { actionId: "shop." + name, ...ext({ refusals: [],
    action: { access: "shop.desk", contract: { actionId: "shop." + name, bindings: [{ mode: "pin", name: "order", objectType: "shop.Order" }] }, inputSchema: {} } }) } })),
  { kind: "policy", artifactId: "shop.desk.policy", payload: { policyId: "shop.desk", rules: [
    { actions: ["shop.approve"], resourceType: "shop.Order", allOf: [{ role: { anyOf: [...made.approve] } }, { resource: { name: "created_by", op: "ne", value: { principalAttribute: "subject_id" } } }] },
    { actions: ["shop.ship"], resourceType: "shop.Order", allOf: [{ role: { anyOf: [...made.ship] } }] },
    { actions: ["norn.read"], resourceType: "shop.Parcel", allOf: [{ role: { anyOf: [...made.read] } }] },
  ], ...ext({ access: { policyId: "shop.desk", roles: [], grants: {}, reveal: Object.fromEntries(made.reveal.map(role => [role, ["shop.private"]])) } }) } },
]
const policy = Arbitrary.all({ approve: least, ship: least, read: least, reveal: least, held: some })

law("a person gets only the actions, records and reveals the policy gives their roles", policy, ({ held, ...made }) => {
  const model = memberModel(shop(made), held, "r")
  const wanted = [["shop.approve", made.approve], ["shop.ship", made.ship]] as const
  deepStrictEqual(model.actions.map(action => action.id).sort(), wanted.filter(([, who]) => meets(who, held)).map(([id]) => id))
  ok(model.actions.every(action => action.roles.length && action.roles.every(role => held.includes(role))))
  deepStrictEqual(model.objects.some(object => object.type === "shop.Parcel"), meets(made.read, held))
  const order = model.objects.find(object => object.type === "shop.Order")
  deepStrictEqual(!!order, meets(made.approve, held) || meets(made.ship, held))
  if (order) deepStrictEqual(order.fields.filter(field => field.revealable).map(field => field.key), meets(made.reveal, held) ? ["note"] : [])
})

law("nobody is asked to approve their own record", Arbitrary.all({ actor: literals(["ana", "sam"]), maker: literals(["ana", "sam", "lee"]), prefix: flag }), async ({ actor, maker, prefix }) => {
  const made = shop({ approve: ["lead"], ship: ["lead"], read: ["lead"], reveal: ["auditor"] })
  const model = memberModel(made, ["lead"], "r"), object = model.objects.find(item => item.type === "shop.Order")!
  const row: CellRow = { id: "o1", version: 1, state: "", values: { code: "o1", created_by: prefix ? "user:" + maker : maker } }
  const context: WorkContext = { actor: "user:" + actor, roles: ["lead"], practice: false, locale: "en", names: new Map(), people: async () => ({}), read: async type => type === "shop.Order" ? [row] : [] }
  const list = await generatedAdapter(model, object).load(context)
  const offered = list.rows[0]!.offers.filter(offer => !offer.blocked).map(offer => offer.action)
  deepStrictEqual(offered.includes("shop.approve"), actor !== maker)
  ok(offered.includes("shop.ship"))
}, 60)

const marks = ["a.low", "a.high"]
const markset = Arbitrary.map(Arbitrary.array(flag, { minLength: 2, maxLength: 2 }), kept => marks.filter((_, i) => kept[i]))
const scope = { orgId: "local", environmentId: "dev" }, dimensions = { scope: { dimensions: ["org", "environment"] } }
law("a view opens only for a reader who can clear every mark it touches",
  Arbitrary.all({ readers: least, held: some, low: least, high: least, object: markset, column: markset, filter: markset, key: markset, group: markset }), made => {
    const property = (own: readonly string[]) => ({ markings: own, type: text })
    const artifacts = [
      { kind: "entity", artifactId: "a.Order.entity", scope, payload: { objectType: { name: "a.Order" }, ...ext({
        object: { name: "a.Order", scope: ["org", "environment"], unique: [["key"]], markings: made.object,
          properties: { key: property(made.key), column: property(made.column), filter: property(made.filter), group: property(made.group), unused: property(marks) } },
        views: [{ viewId: "a.list", from: "a.Order", access: "a.review", defaultLimit: 10, maxLimit: 10, groupBy: ["group"], filter: { lets: [{ op: { kind: "exists", path: { property: "filter" } } }] },
          select: [{ name: "shown", ty: { kind: "text" }, value: { kind: "field", path: { property: "column" } } }] }] }) } },
      { kind: "policy", artifactId: "a.review.policy", scope, payload: { policyId: "a.review", ...ext({ access: { policyId: "a.review" } }), rules: [
        { ruleId: "read", actions: ["norn.read"], resourceType: "a.Order", ...dimensions, allOf: [{ role: { anyOf: made.readers } }] },
        ...[made.low, made.high].map((who, i) => ({ ruleId: "reveal" + i, actions: ["norn.reveal"], resourceType: "norn.Marking", ...dimensions, allOf: [{ role: { anyOf: who } }, { marking: { anyOf: [marks[i]] } }] })),
      ] } },
    ] as unknown as Parameters<typeof installedView>[0]
    const needed = new Set([...made.object, ...made.column, ...made.filter, ...made.key, ...made.group])
    const cleared = (!needed.has("a.low") || meets(made.low, made.held)) && (!needed.has("a.high") || meets(made.high, made.held))
    deepStrictEqual(installedView(artifacts, "a.Order", "a.list").permits(made.held), meets(made.readers, made.held) && cleared)
  })

const stages = ["open", "counted", "reconciled", "closed"]
const duty: Record<string, string> = { open: "treasury.submit_count", counted: "treasury.reconcile_count", reconciled: "treasury.close_shift", closed: "treasury.open_shift" }
law("only the assigned cashier counts, only somebody else reviews, and only a reviewer sees the expected cash",
  Arbitrary.all({ stage: constantFrom(stages), mine: flag, cashier: flag, supervisor: flag, open: flag }), async ({ stage, mine, cashier, supervisor, open }) => {
    const person = mine ? "user:sam" : "user:lee", shift = { account_code: "Till", shift_number: 1 }
    const rows: Record<string, CellRow[]> = {
      "treasury.CashAccount": [{ id: "till", version: 1, state: stage, revealable: open ? [] : ["expected_balance"], values: { status: stage, resource_code: "Till", currency: "USD", assigned_cashier_id: person, shift_number: 1, ...(open ? { expected_balance: "731.25" } : {}) } }],
      "treasury.CashCount": stage === "open" ? [] : [{ id: "count", version: 1, state: "", values: { ...shift, counted_amount: "731.25" } }],
      "treasury.CountReview": stage === "reconciled" || stage === "closed" ? [{ id: "review", version: 1, state: "", values: { ...shift, outcome: "passed", reconciler_principal: "user:kim" } }] : [],
      "treasury.CountVariance": [],
    }
    const held = [...cashier ? ["cashier"] : [], ...supervisor ? ["supervisor"] : []]
    const context: WorkContext = { actor: "user:sam", roles: held, practice: false, locale: "en", names: new Map(), people: async () => ({}), read: async type => rows[type]! }
    const row = (await cashCount.load(context)).rows[0]!
    const may = stage === "open" ? cashier && mine : supervisor && !mine && (stage !== "counted" || open)
    deepStrictEqual(row.offers.filter(offer => !offer.recovery).map(offer => offer.action), may ? [duty[stage]] : [])
    const reviewer = supervisor && !mine
    deepStrictEqual(!!row.reveals?.length, reviewer && !open)
    if (!reviewer) ok(!JSON.stringify(row).includes("731.25"))
  })

const page: WorkPage = { id: "cash-count", title: "Cash count", source: "treasury.CashAccount", definition: "a".repeat(64), size: 12, accent: "indigo",
  bindings: [{ action: "treasury.reconcile_count", scope: "record", after: "record", roles: ["supervisor"], ids: ["account", "count", "review", "variance"], inputs: [] }] }
const reviewer = { user: { id: "kim" }, principal: "user:kim", organization: { id: "one" }, roles: ["supervisor"], environmentId: "main", practice: false, revision: "1", sessionPin: "s", operations: true,
  operationPages: [page], versionedReveal: true }
const purpose = "Review submitted count"
const receipt = { objectType: "treasury.CashAccount", id: "till", version: 3, property: "expected_balance", actor: "user:kim", purpose, receiptHash: "b".repeat(64) }
law("a protected value appears only with a receipt for this person, record, version, field and reason",
  Arbitrary.all({ field: constantFrom(["", ...Object.keys(receipt)]), status: literals([200, 200, 200, 400, 403, 412, 503]), during: literals(["", "", "hide", "revoke"]) }), async ({ field, status, during }) => {
    hideProtected()
    let profile: typeof reviewer = { ...reviewer }
    const send: Send = async (path, init) => {
      if (path === "/api/me") return Response.json(profile)
      if (init.method === "POST") {
        if (during === "hide") hideProtected()
        if (during === "revoke") profile = { ...reviewer, revision: "2" }
        const sent = JSON.parse(String(init.body)) as Record<string, unknown>
        deepStrictEqual([new Headers(init.headers).get("if-match"), sent.expectedVersion, sent.property], ["\"3\"", 3, "expected_balance"])
        return Response.json({ value: 731.25, receipt: field ? { ...receipt, [field]: field === "version" ? 4 : "other" } : receipt }, { status })
      }
      const objectType = new URL(path, "http://localhost").pathname.split("/").at(-1)!
      const records = objectType !== "treasury.CashAccount" ? [] : [{ id: "till", objectType, version: 3, scope: "one/main", withheld: false, withheldProperties: [], masked: { expected_balance: { revealable: true } },
        values: { status: "counted", resource_code: "Till", currency: "USD", assigned_cashier_id: "user:lee", shift_number: 1 } }]
      return Response.json({ objectType, records, next: null, quarantineCount: 0, total: { count: records.length, approximate: false } })
    }
    const { pin } = workSession(reviewer, [cashCount])
    const queue = () => loadQueue(send, [cashCount], page.id, pin, "till", "", 0, "all")
    const before = await queue()
    ok(!JSON.stringify(before).includes("731.25"))
    const answer = await showProtected(send, [cashCount], page.id, pin, "till", "reveal-0", before.stamp)
    const good = !field && status === 200 && !during
    deepStrictEqual(answer.status === "confirmed", good)
    profile = { ...reviewer }
    deepStrictEqual(JSON.stringify(await queue()).includes("731.25"), good)
    hideProtected()
  }, 150)

law("a step is sent only with the exact action, place, targets and inputs its page declares",
  Arbitrary.all({ action: flag, scope: flag, ids: flag, input: flag }), made => {
    const own: WorkPage = { ...page, bindings: [{ action: "treasury.close_shift", scope: "record", after: "record", roles: ["supervisor"], ids: ["account"], inputs: [{ name: "note", kind: "text" }] }] }
    const send = () => bindCommand(own, made.scope ? "record" : "setup", { action: made.action ? "treasury.close_shift" : "treasury.open_shift",
      ids: made.ids ? { account: "a" } : { count: "a" }, input: made.input ? { note: "x" } : { note: 1 } })
    let sent = true
    try { send() } catch { sent = false }
    deepStrictEqual(sent, made.action && made.scope && made.ids && made.input)
  }, 40)

const revision = "1".repeat(64)
const me = { user: { id: "ana", name: "Ana", email: "ana@example.test" }, organization: { id: "one", name: "One", role: "member" }, environmentId: "main", workspaceContext: "c1", accessMode: "standard",
  sessionBinding: { revision, authMethod: "password" }, studioFeatures: { browserTools: true }, memberDuties: ["review"] }
const moved: Record<string, Record<string, unknown>> = {
  user: { user: { ...me.user, id: "sam" } }, organization: { organization: { ...me.organization, id: "two" } }, role: { organization: { ...me.organization, role: "viewer" } }, environment: { environmentId: "stage" },
  access: { accessMode: "restricted" }, revision: { sessionBinding: { revision: "2".repeat(64), authMethod: "password" } }, features: { studioFeatures: {} }, duties: { memberDuties: [] },
}
const change = constantFrom(["none", ...Object.keys(moved)])
law("any change of person, workspace, role, access, features or duties stops the open page",
  Arbitrary.all({ change, cached: flag, status: literals([200, 200, 401, 403, 429, 503]) }), async ({ change: kind, cached, status }) => {
    let now: unknown = me, answer = 200, reads = 0
    const send = async () => { reads++; return answer === 200 ? Response.json(now) : new Response("private body", { status: answer }) }
    const open = await workspace(send, workspacePin(me), ["review"], cached ? () => me : undefined)
    deepStrictEqual(reads, cached ? 0 : 1)
    now = { ...me, ...moved[kind] }
    answer = status
    const failed = await open.confirm().then(() => "", (error: unknown) => String(error))
    deepStrictEqual(failed === "", kind === "none" && status === 200)
    ok(!failed.includes("private body"))
    if (kind !== "none" && kind !== "duties") await rejects(workspace(send, workspacePin(me), ["review"], () => now))
  })

law("a chosen workspace is accepted only when the server names the same one",
  Arbitrary.all({ asked: literals(["c1", "c2"]), named: literals(["c1", "c2", ""]), org: literals(["", "one", "two"]), bound: flag, status: literals([200, 200, 200, 403, 409, 503]) }), async made => {
    const { workspaceContext: _, sessionBinding, ...rest } = me
    const read = studioSession({ origin: "https://studio.example.test", dispatch: async () => Response.json({ ...rest, ...(made.named ? { workspaceContext: made.named } : {}), ...(made.bound ? { sessionBinding } : {}) }, { status: made.status }) })
    const request = new Request("https://studio.example.test/work/api/me" + (made.org ? "?orgId=" + made.org : ""), { headers: { cookie: "s=1", "x-norn-workspace-context": made.asked } })
    const session = await read(request).catch(() => undefined)
    deepStrictEqual(!!session, made.status === 200 && made.named === made.asked && made.org !== "two" && made.bound)
  })

law("a protected read never overlaps another write in the same workspace", Arbitrary.array(Arbitrary.all({ start: flag, secret: flag, at: between(0, 9) }), { maxLength: 24 }), steps => {
  const enter = cellWrites(), open: { secret: boolean; leave: () => void }[] = []
  for (const step of steps) {
    if (!step.start) { open.splice(step.at % Math.max(open.length, 1), 1)[0]?.leave(); continue }
    const leave = enter("cell", step.secret)
    deepStrictEqual(!!leave, !open.some(entry => entry.secret) && !(step.secret && open.length))
    if (leave) open.push({ secret: step.secret, leave })
    ok(!open.some(entry => entry.secret) || open.length === 1)
  }
})

const remote = { tools: agentDefinition().tools.filter(tool => tool.remote).map(tool => ({ name: tool.name,
  inputSchema: { required: tool.name === "norn_search_types" ? ["query"] : tool.name === "norn_type_detail" ? ["type"] : [] } })), pages: [] }
const toolCall = Arbitrary.all({ tool: constantFrom(["norn_search_types", "norn_type_detail"]), change: literals(["none", "revoked", "reduced", "replaced", "foreign", "withdrawn"]),
  at: between(1, 4), secret: between(1, 999) })

law("a tool answer reaches an agent only when its access and the installed model stayed the same throughout", toolCall, async ({ tool, change, at, secret }) => {
  const type = "vault.Item" + String(secret).padStart(3, "0"), scope = { orgId: "org", environmentId: "dev" }
  let asked = 0
  const host = withStudioTools({ async fetch(request) {
    const now = ++asked >= at ? change : "none", path = new URL(request.url).pathname
    if (now === "revoked") return new Response(null, { status: 403 })
    if (path === "/v1/mcp") {
      const { id } = await request.json() as { id: number }
      return Response.json({ jsonrpc: "2.0", id, result: { catalogDigest: now === "reduced" ? "less" : "full", tools: [{ name: "native" }] } })
    }
    return Response.json({ version: 2, receiptSha256: (now === "replaced" ? "b" : "a").repeat(64), admitted: now !== "withdrawn", scope: now === "foreign" ? { ...scope, orgId: "other" } : scope,
      artifacts: [{ kind: "entity", scope, payload: { objectType: { name: type, properties: [], links: [] }, ...ext({ object: { name: type }, views: [] }) } }] })
  } }, remote as never)
  const response = await host.fetch(new Request("https://norn-host/v1/mcp?orgId=org&environmentId=dev", { method: "POST", headers: { authorization: "Bearer test" },
    body: JSON.stringify({ jsonrpc: "2.0", id: 7, method: "tools/call", params: { name: tool, arguments: tool === "norn_search_types" ? { query: "vault" } : { type } } }) }))
  const shown = (await response.text()).includes(type)
  const same = { none: [1, 2, 3, 4], revoked: [], reduced: [1], replaced: [1, 2, 4], foreign: [4], withdrawn: [4] } as Record<string, number[]>
  const steady = same[change]!.includes(at)
  ok(shown === steady, JSON.stringify({ shown, steady, asked }))
})
