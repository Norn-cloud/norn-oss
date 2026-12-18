import { generateKeyPairSync, sign } from "node:crypto"
import { mkdtempSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { createHttpTransport, type NornTransport } from "../../tools/norn-ts/src/client/http.ts"

type Request = (path: string, body?: unknown, role?: string) => Promise<Record<string, unknown>>
export async function cell(
  run: (
    request: Request,
    transport: NornTransport,
    connection: { baseUrl: string; bearer: (role: string) => string; requester: NornTransport },
  ) => Promise<void>,
) {
  const root = mkdtempSync(join(tmpdir(), "proof-"))
  const { privateKey, publicKey } = generateKeyPairSync("rsa", { modulusLength: 2048 })
  const jwks = { keys: [{ ...publicKey.export({ format: "jwk" }), alg: "RS256", use: "sig", kid: "demo" }] }
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    fetch(req) {
      return Response.json(
        req.url.endsWith("/jwks.json")
          ? jwks
          : {
              issuer,
              jwks_uri: issuer + "/jwks.json",
              response_types_supported: [],
              subject_types_supported: ["public"],
              id_token_signing_alg_values_supported: ["RS256"],
            },
      )
    },
  })
  const issuer: string = server.url.origin
  const org = "org_demo",
    environment = "dev"
  let host: ReturnType<typeof Bun.spawn> | undefined
  try {
    const child = Bun.spawn(
      [
        "norn",
        "serve",
        "--org",
        org,
        "--env",
        environment,
        "--data-dir",
        root,
        "--source",
        "src",
        "--bind",
        "127.0.0.1:0",
        "--oidc-issuer",
        issuer,
      ],
      {
        stdout: "pipe",
        stderr: "pipe",
        env: { HOME: root, PATH: process.env.PATH ?? "", XDG_CACHE_HOME: join(root, "cache") },
      },
    )
    host = child
    const ready = Promise.withResolvers<string>()
    const read = async (stream: ReadableStream<Uint8Array>) => {
      let log = ""
      for await (const chunk of stream) {
        log = (log + new TextDecoder().decode(chunk)).slice(-3000)
        const m = log.match(/norn serve listening on (http:\/\/127\.0\.0\.1:\d+)\s/)
        if (m) ready.resolve(m[1]!)
      }
      return log
    }
    void Promise.all([read(child.stdout), read(child.stderr)]).then(
      (logs) => ready.reject(Error(logs.join(" "))),
      ready.reject,
    )
    const timer = setTimeout(() => ready.reject(Error("Cell startup timed out")), 10000)
    const url = await ready.promise.finally(() => clearTimeout(timer))
    function auth(role: string) {
      const now = Math.floor(Date.now() / 1000)
      const part = (x: unknown) => Buffer.from(JSON.stringify(x)).toString("base64url")
      const header = part({ alg: "RS256", typ: "JWT", kid: "demo" })
      const payload = part({
        iss: issuer,
        aud: "norn-cell",
        sub: role === "requester" ? "requester_1" : "reviewer_1",
        iat: now,
        exp: now + 120,
        norn: { kind: "user", org, env: environment, role: "member", amr: "oauth", domainRoles: [role] },
      })
      const message = header + "." + payload
      return "Bearer " + message + "." + sign("RSA-SHA256", Buffer.from(message), privateKey).toString("base64url")
    }
    const request: Request = async (path, body, role = "reviewer") => {
      const res = await fetch(url + path + "?orgId=" + org + "&environmentId=" + environment, {
        method: body ? "POST" : "GET",
        headers: { authorization: auth(role), "Content-Type": "application/json" },
        body: JSON.stringify(body),
        redirect: "error",
        signal: AbortSignal.timeout(4000),
      })
      return (await res.json()) as Record<string, unknown>
    }
    await run(
      request,
      createHttpTransport({
        baseUrl: url,
        orgId: org,
        environmentId: environment,
        headers: () => ({ authorization: auth("reviewer") }),
      }),
      {
        baseUrl: url,
        bearer: auth,
        requester: createHttpTransport({
          baseUrl: url,
          orgId: org,
          environmentId: environment,
          headers: () => ({ authorization: auth("requester") }),
        }),
      },
    )
  } finally {
    if (host) {
      host.kill()
      await host.exited
    }
    server.stop(true)
    rmSync(root, { recursive: true, force: true })
  }
}
