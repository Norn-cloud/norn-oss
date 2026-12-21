import { expect, test } from "bun:test"
import { SessionFailure, workspace, workspacePin, workspaceScope } from "../exact/dashboard.ts"

const revision = "1".repeat(64)
const me = (change: Record<string, unknown> = {}) => ({
  user: { id: "member-1" },
  organization: { id: "org-1", role: "member" },
  environmentId: "dev",
  workspaceContext: "context-1",
  accessMode: "standard",
  sessionBinding: { revision, authMethod: "password" },
  studioFeatures: { browserTools: true },
  memberDuties: ["review"],
  ...change,
})

function server(...profiles: unknown[]) {
  const reads: RequestInit[] = []
  const send = async (path: string, init: RequestInit) => {
    expect(path).toBe("/api/me")
    reads.push(init)
    const next = profiles.length > 1 ? profiles.shift() : profiles[0]
    return next instanceof Response ? next : Response.json(next)
  }
  return { send, reads }
}

test("the pin is the canonical scope derivation", () => {
  expect(workspacePin(me())).toBe(JSON.stringify(workspaceScope(me())))
  expect(JSON.parse(workspacePin(me()))).toEqual({ org: "org-1", env: "dev", user: "member-1", role: "member",
    accessMode: "standard", revision, browserTools: true })
})

test("a cached projection whose pin differs from the expected pin is refused", async () => {
  const { send, reads } = server(me())
  const expected = workspacePin(me())
  await expect(workspace(send, expected, ["review"], () => me({ accessMode: "restricted" }))).rejects.toThrow("Workspace changed")
  expect(reads).toHaveLength(0)
})

test("a matching cached projection skips the first fetch", async () => {
  const { send, reads } = server(me())
  const scope = await workspace(send, workspacePin(me()), ["review"], async () => me())
  expect(reads).toHaveLength(0)
  expect(scope.pin).toBe(workspacePin(me()))
  expect(scope.duties).toEqual(["review"])
})

test("confirm always reads the server even with a cache", async () => {
  const { send, reads } = server(me())
  const scope = await workspace(send, workspacePin(me()), ["review"], () => me())
  await scope.confirm()
  await scope.confirm()
  expect(reads).toHaveLength(2)
  for (const init of reads) {
    expect(init.cache).toBe("no-store")
    expect(new Headers(init.headers).get("x-norn-session-projection")).toBe("1")
    expect(new Headers(init.headers).get("x-norn-session-duties")).toBe("review")
  }
})

for (const [name, change] of [
  ["access mode", { accessMode: "restricted" }],
  ["session revision", { sessionBinding: { revision: "2".repeat(64), authMethod: "password" } }],
  ["Studio feature", { studioFeatures: {} }],
  ["duties", { memberDuties: [] }],
] as const) {
  test("confirm refuses a server scope that changed only its " + name, async () => {
    const { send, reads } = server(me(change))
    const scope = await workspace(send, workspacePin(me()), ["review"], () => me())
    await expect(scope.confirm()).rejects.toThrow("Workspace changed")
    expect(reads).toHaveLength(1)
  })
}

test("confirm fails closed when the server read fails", async () => {
  for (const [status, reason] of [[401, "signed-out"], [403, "denied"], [429, "limited"], [503, "unavailable"]] as const) {
    const { send, reads } = server(new Response("private body", { status }))
    const scope = await workspace(send, workspacePin(me()), ["review"], () => me())
    const failure = await scope.confirm().then(() => null, (error: unknown) => error)
    expect(failure).toBeInstanceOf(SessionFailure)
    expect(failure).toMatchObject({ message: "Dashboard unavailable", reason })
    expect(String(failure)).not.toContain("private body")
    expect(reads).toHaveLength(1)
  }
})

test("without a cache the first scope read is fetched", async () => {
  const { send, reads } = server(me())
  const scope = await workspace(send, workspacePin(me()), ["review"])
  expect(reads).toHaveLength(1)
  await scope.confirm()
  expect(reads).toHaveLength(2)
})
