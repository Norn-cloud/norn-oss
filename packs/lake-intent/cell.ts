import type { NornTransport } from "../../tools/norn-ts/src/client/http.ts"
import { withSignedCell, type TestPrincipal } from "../../tools/norn-ts/src/testing.ts"

type Request = (path: string, body?: unknown, role?: string) => Promise<Record<string, unknown>>
export async function cell(
  run: (
    request: Request,
    transport: NornTransport,
    connection: { baseUrl: string; bearer: (role: string) => string },
  ) => Promise<void>,
) {
  const orgId = "org_demo"
  const environmentId = "dev"
  return withSignedCell({ project: import.meta.dir, source: "src", orgId, environmentId }, async (host) => {
    const actor = (role: string): TestPrincipal => ({ subject: "reviewer_1", role: "member", domainRoles: [role] })
    const bearer = (role: string) => host.authorization(actor(role))
    const request: Request = async (path, body, role = "reviewer") => {
      const url = new URL(path, host.baseUrl)
      if (url.origin !== host.baseUrl) throw Error("Expected a local cell path")
      url.searchParams.set("orgId", orgId)
      url.searchParams.set("environmentId", environmentId)
      const res = await fetch(url, {
        method: body === undefined ? "GET" : "POST",
        headers: { authorization: bearer(role), "Content-Type": "application/json" },
        ...(body === undefined ? {} : { body: JSON.stringify(body) }),
        redirect: "error",
        signal: AbortSignal.timeout(4000),
      })
      const data: unknown = await res.json()
      if (typeof data !== "object" || data === null || Array.isArray(data)) throw Error("Expected a cell reply")
      return Object.fromEntries(Object.entries(data))
    }
    await run(request, host.transport(actor("reviewer")), { baseUrl: host.baseUrl, bearer })
  })
}
