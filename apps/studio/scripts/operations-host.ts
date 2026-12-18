import { createHash, createPublicKey, generateKeyPairSync, sign as signBytes } from "node:crypto"
import { sampleSessions } from "./operations-sample.ts"
import { studioSession, type StudioService, type StudioSession } from "./studio-session.ts"
import { chmod, lstat, mkdir, readFile, readdir, realpath, writeFile } from "node:fs/promises"
import { isAbsolute, join, relative, resolve, sep } from "node:path"
import { homedir } from "node:os"

const audience = "norn-cell"
const json = (body: unknown, status = 200, headers: HeadersInit = {}) =>
  Response.json(body, { status, headers: { "cache-control": "no-store", "cross-origin-resource-policy": "same-origin", ...headers } })
const denied = (status = 403) => new Response(null, { status, headers: { "cache-control": "no-store" } })
const safeSegment = (value: string) => /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(value) && value !== "." && value !== ".."
async function boundedBytes(request: Request, limit: number) {
  if (!request.body) return new Uint8Array()
  const reader = request.body.getReader()
  const chunks: Uint8Array[] = []
  let length = 0
  try {
    while (true) {
      const { done, value } = await reader.read()
      if (done) break
      length += value.byteLength
      if (length > limit) {
        await reader.cancel()
        return null
      }
      chunks.push(value)
    }
    return Buffer.concat(chunks)
  } catch { return null }
}

export type OperationsHostUser = {
  id: string
  name: string
  workspaceRoles: Record<string, string[]>
}

export type OperationsWorkspace = {
  id: string
  name: string
  environmentId: string
  practice: boolean
  sourcePaths: Record<string, string>
}

export type OperationsHostOptions = {
  home: string
  assets: string
  users: OperationsHostUser[]
  workspaces: OperationsWorkspace[]
  revision: () => string
  pages?: (workspaceId: string) => unknown
  identity: { kind: "sample" } | ({ kind: "studio" } & StudioService)
  host?: string
  port?: number
  binary?: string
  tokenLifetimeSeconds?: number
}

type Cell = { origin: string; child: ReturnType<typeof Bun.spawn> }

function b64url(value: Uint8Array | string) {
  return Buffer.from(value).toString("base64url")
}

function tokenClaims(issuer: string, workspace: OperationsWorkspace, session: StudioSession, roles: string[], now: number, lifetime: number) {
  return {
    iss: issuer,
    aud: audience,
    sub: session.user.id,
    iat: now,
    exp: now + lifetime,
    norn: {
      kind: "user",
      org: workspace.id,
      env: workspace.environmentId,
      role: "member",
      amr: session.amr,
      domainRoles: roles,
    },
  }
}

function signJwt(privateKey: string, issuer: string, workspace: OperationsWorkspace, session: StudioSession, roles: string[], lifetime: number) {
  const now = Math.floor(Date.now() / 1000)
  const head = b64url(JSON.stringify({ alg: "RS256", typ: "JWT", kid: "local-studio" }))
  const body = b64url(JSON.stringify(tokenClaims(issuer, workspace, session, roles, now, lifetime)))
  const value = head + "." + body
  return value + "." + signBytes("RSA-SHA256", Buffer.from(value), privateKey).toString("base64url")
}

async function bindWorkspace(data: string, workspace: OperationsWorkspace, authority: string) {
  await mkdir(data, { recursive: true, mode: 0o700 })
  if (await realpath(data) !== data) throw Error("Use a private cell directory without symbolic links")
  const binding = JSON.stringify({ authority, id: workspace.id, environmentId: workspace.environmentId, practice: workspace.practice })
  const marker = join(data, "workspace.json")
  if (!(await readdir(data)).length) await writeFile(marker, binding, { mode: 0o600, flag: "wx" })
  if (!(await lstat(marker)).isFile() || await readFile(marker, "utf8") !== binding)
    throw Error("Cannot change a cell’s identity provider, workspace, environment or practice setting")
  const dir = join(data, "sources")
  await mkdir(dir, { recursive: true, mode: 0o700 })
  if (await realpath(dir) !== dir) throw Error("Unexpected source directory")
  const files = new Set(await readdir(dir))
  for (const [namespace, source] of Object.entries(workspace.sourcePaths)) {
    if (!safeSegment(namespace) || !isAbsolute(source) || !source.endsWith(".ts")) throw Error("Invalid typed source registry")
    const name = namespace + ".norn.ts"
    const file = join(dir, name)
    const contents = await readFile(source)
    if (!files.delete(name)) await writeFile(file, contents, { mode: 0o600, flag: "wx" })
    else if (!(await lstat(file)).isFile() || !(await readFile(file)).equals(contents))
      throw Error("The installed domain changed. Migrate the cell before updating the source.")
  }
  if (files.size) throw Error("Unexpected installed sources. Migrate the cell before removing an app.")
  return dir
}

function allowedNativeRoute(method: string, path: string) {
  if (method === "GET") return /^\/v1\/(?:definitions|defs|labels|objects\/[^/]+(?:\/[^/]+)?|views\/[^/]+)$/.test(path)
  if (method !== "POST") return false
  return /^\/v2\/actions\/[A-Za-z0-9._~-]+(?:\/(?:capability|accept-review|review|preflight|definitions|snapshot))?$/.test(path) ||
    /^\/v1\/objects\/[^/]+\/[^/]+(?::reveal|\/reveal)$/.test(path) ||
    /^\/v1\/views\/[^/]+\/decision$/.test(path)
}

async function fileBody(path: string, assets: string) {
  let pathname: string
  try { pathname = decodeURIComponent(new URL("http://127.0.0.1" + path).pathname) }
  catch { return null }
  if (pathname.includes("\0") || pathname.split("/").some(part => part.startsWith("."))) return null
  const rel = pathname === "/" ? "index.html" : pathname.slice(1)
  let base: string
  let target: string
  try {
    base = await realpath(assets)
    target = await realpath(resolve(assets, rel))
  } catch { return null }
  const fromRealAssets = relative(base, target)
  if (fromRealAssets.startsWith(".." + sep) || fromRealAssets === ".." || fromRealAssets === "") return null
  try { return await readFile(target) } catch { return null }
}

async function launchCell(options: OperationsHostOptions, workspace: OperationsWorkspace, issuer: string, binary: string): Promise<Cell> {
  const root = resolve(options.home)
  const data = join(root, "cells", workspace.id)
  const sources = await bindWorkspace(data, workspace, options.identity.kind === "studio" ? options.identity.origin : "sample")
  const child = Bun.spawn([binary, "serve", "--org", workspace.id, "--env", workspace.environmentId, "--bind", "127.0.0.1:0",
    "--source", sources, "--data-dir", data, "--oidc-issuer", issuer], {
    env: { HOME: root, XDG_CACHE_HOME: join(root, "cache"), PATH: process.env.PATH ?? "/usr/bin:/bin", RUSTUP_TOOLCHAIN: "1.100.0" },
    stdout: "pipe",
    stderr: "pipe",
  })
  const ready = Promise.withResolvers<string>()
  const read = async (stream: ReadableStream<Uint8Array>) => {
    let tail = ""
    for await (const chunk of stream) {
      tail = (tail + new TextDecoder().decode(chunk)).slice(-8192)
      const match = /norn serve listening on (http:\/\/127\.0\.0\.1:\d+)(?=\s)/.exec(tail)
      if (match) ready.resolve(match[1]!)
    }
  }
  void Promise.all([read(child.stdout), read(child.stderr)]).then(() => ready.reject(Error("Cell stopped")), ready.reject)
  const timer = setTimeout(() => ready.reject(Error("Cell startup timed out")), 30000)
  try {
    return { origin: await ready.promise, child }
  } catch (error) {
    child.kill()
    await child.exited
    throw error
  } finally { clearTimeout(timer) }
}

function sameOrigin(request: Request, origin: string) {
  if (request.headers.get("origin") !== origin) return false
  const site = request.headers.get("sec-fetch-site")
  return site === null || site === "same-origin"
}

function forwardHeaders(request: Request) {
  const headers = new Headers()
  for (const name of ["accept", "content-type", "if-match", "if-none-match", "if-modified-since", "if-unmodified-since"]) {
    const value = request.headers.get(name)
    if (value !== null) headers.set(name, value)
  }
  headers.set("cache-control", "no-store")
  return headers
}

export async function runOperationsHost(options: OperationsHostOptions) {
  const host = options.host ?? "127.0.0.1"
  const port = options.port ?? 8791
  if (host !== "127.0.0.1") throw Error("Work host is loopback only")
  if (!Number.isInteger(port) || port < 0 || port > 65535) throw Error("Invalid operations host port")
  const studio = options.identity.kind === "studio" ? options.identity : null
  const shared = studio ? studioSession(studio) : null
  const root = resolve(options.home)
  const assets = resolve(options.assets)
  if (!isAbsolute(root) || !isAbsolute(assets) || !options.users.length || !options.workspaces.length) throw Error("Invalid operations host configuration")
  const workspaceById = new Map(options.workspaces.map(value => [value.id, value]))
  const userById = new Map(options.users.map(value => [value.id, value]))
  if (workspaceById.size !== options.workspaces.length || userById.size !== options.users.length ||
      options.users.some(user => !safeSegment(user.id) || !user.name ||
        Object.entries(user.workspaceRoles).some(([id, roles]) => !workspaceById.has(id) || !Array.isArray(roles) || !roles.length ||
          new Set(roles).size !== roles.length || roles.some(role => typeof role !== "string" || !/^[a-z][a-z0-9._-]{0,63}$/.test(role)))) ||
      options.workspaces.some(workspace => !safeSegment(workspace.id) || !safeSegment(workspace.environmentId) ||
        !workspace.name || typeof workspace.practice !== "boolean" || !Object.keys(workspace.sourcePaths).length))
    throw Error("Invalid operations host identity registry")

  await mkdir(root, { recursive: true, mode: 0o700 })
  await chmod(root, 0o700)
  await mkdir(join(root, "cache"), { recursive: true, mode: 0o700 })
  const keyPath = join(root, "issuer.pem")
  let privateKey: string
  try {
    privateKey = await readFile(keyPath, "utf8")
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error
    const pair = generateKeyPairSync("rsa", { modulusLength: 2048 })
    privateKey = pair.privateKey.export({ type: "pkcs8", format: "pem" }).toString()
    await writeFile(keyPath, privateKey, { mode: 0o600, flag: "wx" })
  }
  const storedPublic = createPublicKey(privateKey).export({ format: "jwk" })
  const jwks = { keys: [{ ...storedPublic, kid: "local-studio", alg: "RS256", use: "sig" }] }

  const sample = options.identity.kind === "sample" ? sampleSessions(userById, workspaceById) : null
  const readSession = async (request: Request, readPin?: string | null) =>
    shared ? shared(request, readPin) : sample!.read(request)
  const cells = new Map<string, Cell>()
  let issuer = ""
  const tokenLifetime = Math.min(300, Math.max(30, options.tokenLifetimeSeconds ?? 240))
  const binary = options.binary ?? Bun.which("norn") ?? join(homedir(), ".local/bin/norn")
  const server = Bun.serve({
    hostname: host,
    port,
    idleTimeout: 15,
    maxRequestBodySize: 1_048_576,
    async fetch(request) {
      const url = new URL(request.url)
      const browserOrigin = studio?.origin ?? issuer
      const requestHost = request.headers.get("host")
      if (requestHost === new URL(issuer).host && request.method === "GET") {
        if (url.pathname === "/.well-known/openid-configuration")
          return json({ issuer, jwks_uri: issuer + "/.well-known/jwks.json", response_types_supported: [], subject_types_supported: ["public"], id_token_signing_alg_values_supported: ["RS256"] })
        if (url.pathname === "/.well-known/jwks.json") return json(jwks)
      }
      if (sample && requestHost === "localhost:" + new URL(issuer).port && request.method === "GET" && !url.pathname.startsWith("/api/"))
        return Response.redirect(issuer + url.pathname, 307)
      if (requestHost !== new URL(browserOrigin).host) return denied(421)
      if (studio && url.pathname === "/work") return Response.redirect(browserOrigin + "/work/", 308)
      if (studio && !url.pathname.startsWith("/work/")) return denied(404)
      const path = studio ? url.pathname.slice("/work".length) : url.pathname
      const maxBody = request.headers.get("content-length")
      if (maxBody && Number(maxBody) > 1_048_576) return denied(413)
      if (path.startsWith("/api/")) {
        const origin = request.headers.get("origin")
        const site = request.headers.get("sec-fetch-site")
        if ((origin !== null && origin !== browserOrigin) || (site !== null && site !== "same-origin") ||
            (!["GET", "HEAD"].includes(request.method) && !sameOrigin(request, browserOrigin))) return denied()
      }

      const local = sample?.handle(request, path)
      if (local) return local
      const profile = path === "/api/me" && request.method === "GET"
      const gateway = path.startsWith("/api/host/")
      if (path.startsWith("/api/") && !profile && !gateway) return denied(404)
      const bodyBytes = gateway && request.method === "POST" ? await boundedBytes(request, 1_048_576) : undefined
      if (bodyBytes === null) return denied(413)
      const readPin = gateway && request.method === "GET" ? request.headers.get("x-norn-session") : null
      let session: StudioSession | null = null
      if (profile || gateway) {
        try { session = await readSession(request, readPin) } catch { return denied(503) }
        if (!session) return denied(401)
      }
      const activeUser = session && userById.get(session.user.id)
      const assigned = session?.organization && workspaceById.get(session.organization.id)
      const workspace = assigned && assigned.environmentId === session?.environmentId ? assigned : null
      const userRoles = workspace && activeUser && Object.hasOwn(activeUser.workspaceRoles, workspace.id)
        ? activeUser.workspaceRoles[workspace.id] ?? [] : []
      if (profile && session) {
        const assignees = workspace && activeUser && userRoles.includes("supervisor")
          ? options.users.filter(user => user.id !== activeUser.id && Object.hasOwn(user.workspaceRoles, workspace.id) &&
            user.workspaceRoles[workspace.id]?.includes("cashier"))
            .map(user => ({ id: user.id, name: user.name }))
          : []
        return json({
          user: session.user,
          organization: session.organization,
          environmentId: session.environmentId,
          roles: userRoles,
          practice: workspace?.practice ?? false,
          operations: true,
          revision: options.revision(),
          sessionPin: session.pin,
          assignees,
          operationPages: workspace && userRoles.length && options.pages ? options.pages(workspace.id) : [],
        })
      }

      if (gateway) {
        if (!activeUser || !workspace || !session) return denied(403)
        const currentRevision = options.revision()
        const revisionPin = request.headers.get("x-norn-revision")
        const sessionPin = request.headers.get("x-norn-session")
        const pinned = revisionPin !== null || sessionPin !== null
        if ((pinned && (revisionPin !== currentRevision || sessionPin !== session.pin)) ||
            (!["GET", "HEAD"].includes(request.method) && !pinned))
          return json({ status: "stale" }, 409)
        const queryOrg = url.searchParams.getAll("orgId")
        const queryEnv = url.searchParams.getAll("environmentId")
        if (queryOrg.length !== 1 || queryEnv.length !== 1 ||
            queryOrg[0] !== workspace.id || queryEnv[0] !== workspace.environmentId) return denied()
        const cell = cells.get(workspace.id)
        if (!cell) return json({ status: "unavailable" }, 503)
        const endpoint = path.slice("/api/host".length)
        if (!allowedNativeRoute(request.method, endpoint)) return denied(404)
        if (!userRoles.length) return denied(403)
        const currentPin = session.pin
        const currentRoles = JSON.stringify(userRoles)
        const stillCurrent = async () => {
          const latest = await readSession(request, readPin).catch(() => null)
          return latest?.pin === currentPin && latest.user.id === activeUser.id &&
            latest.organization?.id === workspace.id && latest.environmentId === workspace.environmentId &&
            options.revision() === currentRevision && Object.hasOwn(activeUser.workspaceRoles, workspace.id) &&
            JSON.stringify(activeUser.workspaceRoles[workspace.id]) === currentRoles
        }
        const headers = forwardHeaders(request)
        const latestBearer = signJwt(privateKey, issuer, workspace, session, userRoles, tokenLifetime)
        headers.set("authorization", "Bearer " + latestBearer)
        const response = await fetch(cell.origin + endpoint + url.search, {
          method: request.method,
          headers,
          body: bodyBytes,
          redirect: "error",
          signal: AbortSignal.timeout(10_000),
        }).catch(() => null)
        if (!response) return json({ status: "unavailable" }, 503)
        if (!await stillCurrent()) {
          await response.body?.cancel()
          return json({ status: "stale" }, 409)
        }
        const resultHeaders = new Headers(response.headers)
        resultHeaders.set("cache-control", "no-store")
        resultHeaders.delete("set-cookie")
        return new Response(response.body, { status: response.status, headers: resultHeaders })
      }

      if (request.method !== "GET" && request.method !== "HEAD") return denied(405)
      const found = await fileBody(path, assets)
      const extension = /(?:^|\/)[^/]+\.[A-Za-z0-9]{2,8}$/.test(path)
      const fallback = path === "/" || (found === null && !extension && /^\/apps(?:\/[a-z][a-z0-9-]*(?:\/records\/[A-Za-z0-9_-]+)?)?$/.test(path))
      const body = found ?? (fallback ? await fileBody("/", assets) : null)
      if (!body) return denied(404)
      const ext = fallback ? "html" : path.slice(path.lastIndexOf(".") + 1).toLowerCase()
      const type = ({ html: "text/html; charset=utf-8", js: "text/javascript; charset=utf-8", mjs: "text/javascript; charset=utf-8", css: "text/css; charset=utf-8", svg: "image/svg+xml", png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", webp: "image/webp", woff2: "font/woff2", ttf: "font/ttf", wasm: "application/wasm", json: "application/json" } as Record<string, string>)[ext] ?? "application/octet-stream"
      const scheme = ext === "html" ? /<script data-exact-scheme>([^<]*)<\/script>/.exec(body.toString("utf8"))?.[1] : ""
      const schemeHash = scheme ? " 'sha256-" + createHash("sha256").update(scheme).digest("base64") + "'" : ""
      return new Response(request.method === "HEAD" ? null : body, { headers: { "content-type": type, "x-content-type-options": "nosniff", "referrer-policy": "same-origin", "cross-origin-resource-policy": "same-origin", "cache-control": ext === "html" ? "no-store" : "private, max-age=3600", "content-security-policy": "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'" + schemeHash + "; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; frame-ancestors 'none'" } })
    },
  })

  issuer = `http://${host}:${server.port}`
  try {
    for (const workspace of options.workspaces) {
      if (!Object.keys(workspace.sourcePaths).every(namespace => safeSegment(namespace))) throw Error("Invalid typed source registry")
      cells.set(workspace.id, await launchCell(options, workspace, issuer, binary))
    }
  } catch (error) {
    for (const cell of cells.values()) cell.child.kill()
    server.stop(true)
    await Promise.all([...cells.values()].map(cell => cell.child.exited))
    throw error
  }

  return {
    url: issuer,
    revision: options.revision(),
    close: async () => {
      server.stop(true)
      for (const cell of cells.values()) cell.child.kill()
      await Promise.all([...cells.values()].map(cell => cell.child.exited))
      cells.clear()
      sample?.clear()
    },
  }
}
