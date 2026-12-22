import { expect, test } from "bun:test"
import { generateKeyPairSync } from "node:crypto"
import { MembershipChanged, studioSession, type StudioService } from "../scripts/studio-session.ts"
import { confirmedMembers } from "../scripts/work-identity.ts"

const origin = "https://studio.example.test"
const header = "x-norn-workspace-context"
const left = "v1.first.selection"
const right = "v1.second.selection"
const user = { id: "operator", name: "Operator", email: "work@example.test" }
const sessionBinding = { revision: "a".repeat(64), authMethod: "password" }
function request(context?: string, query = "", cookie = "session=one") {
  return new Request(origin + "/work/api/me" + query, {
    headers: { cookie, ...(context === undefined ? {} : { [header]: context }) },
  })
}
function profile(context: string | null) {
  const id = context === right ? "two" : "one"
  return {
    user,
    organization: { id, name: id, role: "member" },
    environmentId: "shared",
    sessionBinding,
    ...(context === null ? {} : { workspaceContext: context }),
  }
}
function service(answer: (context: string | null, request: Request) => Response) {
  const calls: (string | null)[] = []
  const account: StudioService = {
    origin,
    dispatch: async (input) => {
      expect(input.url).toBe(origin + "/api/me")
      expect(input.headers.get("x-norn-session-projection")).toBe("1")
      const selection = input.headers.get(header)
      calls.push(selection)
      return answer(selection, input)
    },
  }
  return { calls, account, read: studioSession(account) }
}

test("queued Work reads share only the same login, selection and pin, and recheck after the batch", async () => {
  const { read, calls } = service((context) => Response.json(profile(context)))
  const [a, b, again, otherAccess, legacy] = await Promise.all([
    read(request(left), "shared"),
    read(request(right), "shared"),
    read(request(left), "shared"),
    read(request("different"), "shared"),
    read(request(), "shared"),
    read(request(left, "", "session=two"), "shared"),
    read(request(left), "different"),
  ])
  expect(calls.filter((value) => value === left)).toHaveLength(3)
  expect(calls).toHaveLength(6)
  expect(a?.organization?.id).toBe("one")
  expect(b?.organization?.id).toBe("two")
  expect(again?.pin).toBe(a?.pin)
  expect(legacy?.pin).not.toBe(a?.pin)
  expect(otherAccess?.pin).not.toBe(a?.pin)
  expect(JSON.stringify(a)).not.toContain(left)
  await read(request(left), "shared")
  expect(calls).toHaveLength(7)
})

test("direct selections require the exact echo, deployed scope and current account binding without legacy retries", async () => {
  const normal = profile(left)
  for (const body of [
    profile(null),
    profile(right),
    { ...normal, organization: null },
    { ...normal, environmentId: null },
    { ...normal, sessionBinding: undefined },
    { ...normal, sessionBinding: { revision: "stale", authMethod: "password" } },
  ]) {
    const { calls, read } = service(() => Response.json(body))
    await expect(read(request(left))).rejects.toThrow()
    expect(calls).toEqual([left])
  }
  for (const status of [403, 409, 503]) {
    const { calls, read } = service(() => new Response(null, { status }))
    await expect(read(request(left))).rejects.toThrow()
    expect(calls).toEqual([left])
  }
  expect(await service(() => new Response(null, { status: 401 })).read(request(left))).toBeNull()
  const { read, calls } = service(() => Response.json(normal))
  for (const context of ["", "one,two", "a".repeat(257)])
    await expect(read(request(context))).rejects.toBeInstanceOf(MembershipChanged)
  await expect(read(request(left, "?workspaceContext=sample"))).rejects.toBeInstanceOf(MembershipChanged)
  expect(calls).toHaveLength(0)
  for (const query of ["?orgId=two", "?environmentId=other", "?orgId=one&orgId=one"])
    await expect(read(request(left, query))).rejects.toBeInstanceOf(MembershipChanged)
  await expect(read(request())).rejects.toBeInstanceOf(MembershipChanged)
})

test("legacy account reads retain their own fallback and never supply a missing selected binding", async () => {
  const calls: string[] = []
  const read = studioSession({
    origin,
    dispatch: async (input) => {
      const path = new URL(input.url).pathname
      calls.push(path)
      if (path === "/api/me") return Response.json({ ...profile(input.headers.get(header)), sessionBinding: undefined })
      return Response.json({
        user,
        session: { id: "login", userId: user.id, authMethod: "password", updatedAt: "now", activeOrganizationId: "one" },
      })
    },
  })
  const session = await read(request())
  expect(session?.organization?.id).toBe("one")
  await expect(read(request(left), session?.pin)).rejects.toBeInstanceOf(MembershipChanged)
  expect(calls).toEqual(["/api/me", "/api/auth/get-session", "/api/me"])
})

test("candidate confirmation is scoped to the same selection, principal, grant revision and sign-in method", async () => {
  const people = [{ id: "casey", name: "Casey" }]
  const key = generateKeyPairSync("rsa", { modulusLength: 2048 })
    .privateKey.export({ format: "pem", type: "pkcs8" })
    .toString()
  const answer = profile(left)
  const { read } = service(() => Response.json(answer))
  const session = await read(request(left))
  if (!session) throw Error("Missing session")
  const { account, calls } = service((context, req) => {
    expect(req.headers.has("x-norn-session-candidates")).toBe(true)
    return Response.json({ ...profile(context), activeCandidates: [true] })
  })
  for (const selection of [undefined, right])
    expect(await confirmedMembers(account, request(selection), session, people, key)).toBeUndefined()
  expect(calls).toHaveLength(0)
  expect(await confirmedMembers(account, request(left), session, people, key)).toEqual(people)
  expect(calls).toEqual([left])
  for (const changed of [
    { workspaceContext: undefined },
    { workspaceContext: right },
    { user: { ...user, id: "another" } },
    { sessionBinding: { ...sessionBinding, authMethod: "magic_link" } },
    { sessionBinding: { ...sessionBinding, revision: "b".repeat(64) } },
    { organization: { ...answer.organization, id: "two" } },
    { environmentId: "another" },
  ]) {
    const other = service(() => Response.json({ ...answer, ...changed, activeCandidates: [true] }))
    expect(await confirmedMembers(other.account, request(left), session, people, key)).toBeUndefined()
    expect(other.calls).toEqual([left])
  }
})
