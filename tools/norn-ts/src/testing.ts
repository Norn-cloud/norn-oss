import { generateKeyPairSync, sign } from "node:crypto"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { Effect } from "effect"

import { createHttpTransport, type NornTransport } from "./client/http.ts"
import { environment } from "./environment.ts"
import { mkdtempSync, rmSync } from "./file-system.ts"

/** Required fields: `project`, `orgId`, `environmentId`. Optional fields: `source`, `executable`, `startupTimeoutMs`. */
export interface SignedCellOptions {
  readonly project: string
  readonly orgId: string
  readonly environmentId: string
  readonly source?: string
  readonly executable?: string
  readonly startupTimeoutMs?: number
}

/** Required fields: `subject`, `role`. Optional fields: `domainRoles`. */
export interface TestPrincipal {
  readonly subject: string
  readonly role: "owner" | "admin" | "member" | "viewer"
  readonly domainRoles?: readonly string[]
}

/** Required fields: `baseUrl`, `authorization`, `transport`, `restart`. */
export interface SignedCell {
  readonly baseUrl: string
  readonly authorization: (actor: TestPrincipal) => string
  readonly transport: (actor: TestPrincipal) => NornTransport
  readonly restart: () => Promise<void>
}

function testIssuer() {
  const { privateKey, publicKey } = generateKeyPairSync("rsa", { modulusLength: 2048 })
  const jwks = { keys: [{ ...publicKey.export({ format: "jwk" }), alg: "RS256", use: "sig", kid: "local" }] }
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    fetch(request): Response {
      const path = new URL(request.url).pathname
      if (path === "/jwks.json") return Response.json(jwks)
      if (path !== "/.well-known/openid-configuration") return new Response(null, { status: 404 })
      return Response.json({
        issuer, jwks_uri: issuer + "/jwks.json", response_types_supported: [],
        subject_types_supported: ["public"], id_token_signing_alg_values_supported: ["RS256"],
      })
    },
  })
  const issuer: string = server.url.origin
  const encode = (value: unknown) => Buffer.from(JSON.stringify(value)).toString("base64url")
  const header = encode({ alg: "RS256", typ: "JWT", kid: "local" })
  return {
    issuer,
    stop: () => server.stop(true),
    authorize(actor: TestPrincipal, org: string, env: string) {
      const now = Math.floor(Date.now() / 1000)
      const message = header + "." + encode({
        iss: issuer, aud: "norn-cell", sub: actor.subject, iat: now, exp: now + 120,
        norn: { kind: "user", org, env, role: actor.role, amr: "oauth", domainRoles: actor.domainRoles ?? [] },
      })
      return "Bearer " + message + "." + sign("RSA-SHA256", Buffer.from(message), privateKey).toString("base64url")
    },
  }
}

function disposableHost(options: SignedCellOptions, root: string, signer: ReturnType<typeof testIssuer>) {
  const { PATH, NORN_REGISTRY } = environment("PATH", "NORN_REGISTRY")
  const { orgId, environmentId } = options
  const project = resolve(options.project)
  const timeout = options.startupTimeoutMs ?? 15_000
  if (!Number.isSafeInteger(timeout) || timeout < 1 || timeout > 2_147_483_647) {
    throw new RangeError("startupTimeoutMs must be a positive 32-bit timer interval")
  }
  let host: ReturnType<typeof Bun.spawn> | undefined
  let base = ""
  let generation = 0
  let closed = false
  let restarting = false

  const stop = async () => {
    base = ""
    if (host) {
      host.kill()
      await host.exited
      host = undefined
    }
  }
  const start = async (install: boolean) => {
    if (closed || restarting) throw Error("The test cell is closed or restarting")
    restarting = true
    try {
      await stop()
      if (closed) throw Error("The test cell is closed")
      const child = Bun.spawn([
        options.executable ?? "norn", "serve", "--org", orgId, "--env", environmentId,
        "--data-dir", root, "--cache-dir", join(root, "cache"), "--bind", "127.0.0.1:0",
        "--oidc-issuer", signer.issuer,
        ...(install ? ["--base", "foundation", "--source", options.source ?? "."] : []),
      ], {
        cwd: project,
        stdout: "pipe",
        stderr: "pipe",
        env: { HOME: root, PATH: PATH ?? "", XDG_CACHE_HOME: join(root, "cache"), ...(NORN_REGISTRY ? { NORN_REGISTRY } : {}) },
      })
      host = child
      const ready = Promise.withResolvers<string>()
      const read = async (stream: ReadableStream<Uint8Array>) => {
        let log = ""
        const decoder = new TextDecoder()
        for await (const chunk of stream) {
          log = (log + decoder.decode(chunk, { stream: true })).slice(-4096)
          const line = log.match(/norn serve listening on (http:\/\/127\.0\.0\.1:\d+)\s/)
          if (line?.[1]) ready.resolve(line[1])
        }
        return log
      }
      void Promise.all([read(child.stdout), read(child.stderr)]).then(
        logs => ready.reject(Error("Test cell exited before startup. " + logs.join(" "))),
        ready.reject,
      )
      const timer = setTimeout(() => ready.reject(Error(`Test cell startup timed out after ${timeout} ms`)), timeout)
      base = await ready.promise.finally(() => clearTimeout(timer))
      generation++
    } finally {
      restarting = false
    }
  }
  const address = () => {
    if (closed || !base || !host || host.exitCode !== null) throw Error("Test cell is unavailable")
    return base
  }
  const authorization = (actor: TestPrincipal) => {
    address()
    return signer.authorize(actor, orgId, environmentId)
  }
  const cell: SignedCell = {
    get baseUrl() { return address() },
    authorization,
    restart: () => start(false),
    transport(actor) {
      const current = generation
      return createHttpTransport({
        baseUrl: address(), orgId, environmentId,
        headers: () => {
          if (current !== generation) throw Error("Reopen the transport after restarting the cell")
          return { authorization: authorization(actor) }
        },
      })
    },
  }
  return { cell, install: () => start(true), close: () => { closed = true; return stop() } }
}

export function withSignedCell<A>(options: SignedCellOptions, use: (cell: SignedCell) => Promise<A>): Promise<A> {
  return Effect.runPromise(Effect.scoped(Effect.gen(function* () {
    const root = yield* Effect.acquireRelease(
      Effect.sync(() => mkdtempSync(join(tmpdir(), "norn-cell-"))),
      path => Effect.sync(() => rmSync(path, { recursive: true, force: true })),
    )
    const signer = yield* Effect.acquireRelease(Effect.sync(testIssuer), value => Effect.promise(value.stop))
    const host = yield* Effect.acquireRelease(
      Effect.sync(() => disposableHost(options, root, signer)),
      value => Effect.promise(value.close),
    )
    yield* Effect.promise(host.install)
    return yield* Effect.promise(() => use(host.cell))
  })))
}
