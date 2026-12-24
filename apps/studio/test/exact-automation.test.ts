import { expect, test } from "bun:test"
import { automationCatalog, readAutomationRun } from "../exact/automation.ts"

const me = () => Response.json({ user: { id: "reader" }, organization: { id: "org_demo", role: "member" }, environmentId: "dev" })
const pin = JSON.stringify({ org: "org_demo", env: "dev", user: "reader", role: "member" })
const run = (step: Record<string, unknown>) => ({ id: "run_1", flow: { id: "ops.daily", title: "Daily ops" },
  generation: 1, version: 1, createdCommitSeq: 4, updatedCommitSeq: 5, terminal: false, steps: [{ id: "start", kind: "start", status: "waiting", ...step }] })
const flow = (id: string) => ({ id, kind: "flow", lifecycle: "active", version: 1, canStart: true })
const definition = (id: string) => ({ id, kind: "flow", lifecycle: "active", version: 1,
  payload: { flow: { id, title: id, version: "1", steps: [{ id: "start", label: "Start" }] } } })

test("automation catalog follows opaque cursors through subsequent pages", async () => {
  const requested: string[] = []
  const expected = pin
  const send = async (path:string) => {
    requested.push(path)
    if (path === "/api/me") return me()
    const url = new URL(path, "https://studio.test")
    if (url.pathname.endsWith("definitions:list")) {
      expect(url.searchParams.get("limit")).toBe("50")
      if (!url.searchParams.has("cursor")) return Response.json({ items: [flow("ops.alpha")], cursor: "c +/=" })
      expect(url.searchParams.get("cursor")).toBe("c +/=")
      return Response.json({ items: [flow("ops.beta")], cursor: null })
    }
    return Response.json(definition(url.pathname.split("/").at(-1)!))
  }
  const first = await automationCatalog(send, expected, "")
  expect(first.flows.map(item => item.id)).toEqual(["ops.alpha"])
  expect(first.next).toBe("c +/=")
  expect(requested.filter(path => new URL(path, "https://studio.test").pathname.endsWith("definitions:list"))).toHaveLength(1)
  const second = await automationCatalog(send, expected, first.next)
  expect(second.flows.map(item => item.id)).toEqual(["ops.beta"])
  expect(second.next).toBe("")
  expect(requested.some(path => path.includes("cursor=c%20%2B%2F%3D"))).toBe(true)
})

test("automation catalog fails closed when the server repeats the active cursor", async () => {
  const expected = pin
  await expect(automationCatalog(async path => {
    if (path === "/api/me") return me()
    const url = new URL(path, "https://studio.test")
    if (url.pathname.endsWith("definitions:list")) return Response.json({ items: [], cursor: "same" })
    throw Error("No flow should be fetched")
  }, expected, "same")).rejects.toThrow("Flow catalog cursor repeated")
})

test("automation run reads allow omitted or null optional step timestamps", async () => {
  for (const step of [{}, { startedAtMs: null, endedAtMs: null }]) {
    const result = await readAutomationRun(async path => path === "/api/me" ? me() : Response.json(run(step)), "run_1", pin)
    expect(result.run.steps[0]).toMatchObject({ started: "", ended: "" })
  }
})

test("automation run rejects malformed supplied step timestamps", async () => {
  await expect(readAutomationRun(async path => path === "/api/me" ? me() : Response.json(run({ startedAtMs: "unknown" })), "run_1", pin))
    .rejects.toThrow("Run record unavailable")
})

test("timer summaries only show disclosed and well-formed overdue counts",async()=>{
  const catalog = (timers:Response) => automationCatalog(async path=>{
    if (path==="/api/me") return me()
    if (path.startsWith("/api/host/v1/cell/timers?")) return timers
    return Response.json({items:[],cursor:null})
  },pin,"")
  const action = {action:"ops.remind",overdue:4,refused:1,oldest:"days",note:"Permission needed"}
  const visible = await catalog(Response.json({actions:[action],partial:true}))
  expect(visible.timers).toEqual([{actions:[{id:action.action,overdue:4,refused:1,oldest:"days",note:action.note}],partial:true}])
  expect((await catalog(new Response(null,{status:403}))).timers).toEqual([])
  expect((await catalog(Response.json({actions:[{...action,refused:5}],partial:false}))).timers).toEqual([])
})
