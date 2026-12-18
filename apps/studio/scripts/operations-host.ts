import { createHash, createPublicKey, generateKeyPairSync, randomBytes, randomInt, sign as signBytes, timingSafeEqual } from "node:crypto"
import { chmod, lstat, mkdir, readFile, readdir, realpath, writeFile } from "node:fs/promises"
import { isAbsolute, join, relative, resolve, sep } from "node:path"
import { homedir } from "node:os"

const audience = "norn-cell"
const json = (body: unknown, status = 200, headers: HeadersInit = {}) =>
  Response.json(body, { status, headers: { "cache-control": "no-store", "cross-origin-resource-policy": "same-origin", ...headers } })
const denied = (status = 403) => new Response(null, { status, headers: { "cache-control": "no-store" } })
const safeSegment = (value: string) => /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(value) && value !== "." && value !== ".."
const cookieName = "norn_studio_session"
const cookieHeader = (value: string, maxAge: number, secure: boolean) => `${cookieName}=${value}; Path=/; HttpOnly; SameSite=Strict; Max-Age=${maxAge}${secure ? "; Secure" : ""}`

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

async function boundedJson(request: Request, limit: number) {
  const body = await boundedBytes(request, limit)
  if (!body) return null
  try { return JSON.parse(body.toString("utf8")) } catch { return null }
}

export type OperationsHostUser = {
  id: string
  email: string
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
  publicOrigin?: string
  host?: string
  port?: number
  onOtp?: (event: { email: string; code: string }) => void
  binary?: string
  tokenLifetimeSeconds?: number
  sessionLifetimeSeconds?: number
}

type Session = { id: string; pin: string; userId: string; workspaceId: string | null; expires: number }
type Cell = { origin: string; child: ReturnType<typeof Bun.spawn> }

function b64url(value: Uint8Array | string) {
  return Buffer.from(value).toString("base64url")
}

function tokenClaims(issuer: string, workspace: OperationsWorkspace, user: OperationsHostUser, roles: string[], now: number, lifetime: number) {
  return {
    iss: issuer,
    aud: audience,
    sub: user.id,
    iat: now,
    exp: now + lifetime,
    norn: {
      kind: "user",
      org: workspace.id,
      env: workspace.environmentId,
      role: "member",
      amr: "password",
      domainRoles: roles,
    },
  }
}

function signJwt(privateKey: string, issuer: string, workspace: OperationsWorkspace, user: OperationsHostUser, roles: string[], lifetime: number) {
  const now = Math.floor(Date.now() / 1000)
  const head = b64url(JSON.stringify({ alg: "RS256", typ: "JWT", kid: "local-studio" }))
  const body = b64url(JSON.stringify(tokenClaims(issuer, workspace, user, roles, now, lifetime)))
  const value = head + "." + body
  return value + "." + signBytes("RSA-SHA256", Buffer.from(value), privateKey).toString("base64url")
}

async function bindWorkspace(data: string, workspace: OperationsWorkspace) {
  await mkdir(data, { recursive: true, mode: 0o700 })
  if (await realpath(data) !== data) throw Error("Use a private cell directory without symbolic links")
  const binding = JSON.stringify({ id: workspace.id, environmentId: workspace.environmentId, practice: workspace.practice })
  const marker = join(data, "workspace.json")
  if (!(await readdir(data)).length) await writeFile(marker, binding, { mode: 0o600, flag: "wx" })
  if (!(await lstat(marker)).isFile() || await readFile(marker, "utf8") !== binding)
    throw Error("Cannot change a cell’s workspace, environment or practice setting")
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
  const sources = await bindWorkspace(data, workspace)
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
      const match = /norn serve listening on (http:\/\/127\.0\.0\.1:\d+)/.exec(tail)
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
  if (host !== "127.0.0.1") throw Error("Operations host is loopback only")
  if (!Number.isInteger(port) || port < 0 || port > 65535) throw Error("Invalid operations host port")
  if (options.publicOrigin) {
    const publicOrigin = new URL(options.publicOrigin)
    if (!["http:", "https:"].includes(publicOrigin.protocol) || publicOrigin.origin !== options.publicOrigin)
      throw Error("Invalid operations browser origin")
  }
  const root = resolve(options.home)
  const assets = resolve(options.assets)
  if (!isAbsolute(root) || !isAbsolute(assets) || !options.users.length || !options.workspaces.length) throw Error("Invalid operations host configuration")
  const workspaceById = new Map(options.workspaces.map(value => [value.id, value]))
  const userByEmail = new Map(options.users.map(value => [value.email.trim().toLowerCase(), value]))
  const userById = new Map(options.users.map(value => [value.id, value]))
  if (workspaceById.size !== options.workspaces.length || userByEmail.size !== options.users.length || userById.size !== options.users.length ||
      options.users.some(user => !safeSegment(user.id) || !user.email.includes("@") || !user.name ||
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
  let publicKey: string
  try {
    privateKey = await readFile(keyPath, "utf8")
    publicKey = await readFile(join(root, "issuer.pub.pem"), "utf8")
  } catch {
    const pair = generateKeyPairSync("rsa", { modulusLength: 2048 })
    privateKey = pair.privateKey.export({ type: "pkcs8", format: "pem" }).toString()
    publicKey = pair.publicKey.export({ type: "spki", format: "pem" }).toString()
    await writeFile(keyPath, privateKey, { mode: 0o600, flag: "wx" })
    await writeFile(join(root, "issuer.pub.pem"), publicKey, { mode: 0o600, flag: "wx" })
  }
  const storedPublic = createPublicKey(publicKey).export({ format: "jwk" })
  const jwks = { keys: [{ ...storedPublic, kid: "local-studio", alg: "RS256", use: "sig" }] }

  const serverState = {
    sessions: new Map<string, Session>(),
    otps: new Map<string, { code: string; expires: number }>(),
    otpRate: new Map<string, { windowAt: number; count: number; lastSent: number }>(),
    cells: new Map<string, Cell>(),
  }
  let issuer = ""
  const tokenLifetime = Math.min(300, Math.max(30, options.tokenLifetimeSeconds ?? 240))
  const sessionLifetime = Math.min(43200, Math.max(300, options.sessionLifetimeSeconds ?? 28800))
  const binary = options.binary ?? Bun.which("norn") ?? join(homedir(), ".local/bin/norn")
  const server = Bun.serve({
    hostname: host,
    port,
    idleTimeout: 15,
    maxRequestBodySize: 1_048_576,
    async fetch(request) {
      const url = new URL(request.url)
      const path = url.pathname
      const browserOrigin = options.publicOrigin ?? issuer
      const secureCookie = browserOrigin.startsWith("https:")
      const requestHost = request.headers.get("host")
      const loopbackHosts = [`${host}:${server?.port ?? port}`, `localhost:${server?.port ?? port}`]
      const publicHost = options.publicOrigin ? new URL(options.publicOrigin).host : null
      if (!requestHost || (requestHost !== publicHost && !loopbackHosts.includes(requestHost))) return denied(421)
      if (request.method === "GET" && path === "/.well-known/openid-configuration")
        return json({ issuer, jwks_uri: issuer + "/.well-known/jwks.json", response_types_supported: [], subject_types_supported: ["public"], id_token_signing_alg_values_supported: ["RS256"] })
      if (request.method === "GET" && path === "/.well-known/jwks.json") return json(jwks)
      const cookie = request.headers.get("cookie")?.split(";").map(item => item.trim()).find(item => item.startsWith(cookieName + "="))?.slice(cookieName.length + 1)
      const session = cookie ? serverState.sessions.get(cookie) : undefined
      const activeUser = session && session.expires > Date.now() ? userById.get(session.userId) : undefined
      const workspace = session?.workspaceId ? workspaceById.get(session.workspaceId) : undefined
      const userRoles = workspace && activeUser && Object.hasOwn(activeUser.workspaceRoles, workspace.id)
        ? activeUser.workspaceRoles[workspace.id] ?? [] : []
      const maxBody = request.headers.get("content-length")
      if (maxBody && Number(maxBody) > 1_048_576) return denied(413)
      if (path.startsWith("/api/")) {
        const origin = request.headers.get("origin")
        const site = request.headers.get("sec-fetch-site")
        if ((origin !== null && origin !== browserOrigin) || (site !== null && site !== "same-origin") ||
            (!["GET", "HEAD"].includes(request.method) && !sameOrigin(request, browserOrigin))) return denied()
      }

      if (path === "/api/auth/email-otp/send-verification-otp" && request.method === "POST") {
        if (request.headers.get("content-type") !== "application/json") return denied(415)
        const body = await boundedJson(request, 1024)
        const email = typeof body?.email === "string" ? body.email.trim().toLowerCase() : ""
        if (!/^[^\s@]{1,128}@[^\s@]{1,128}$/.test(email) || body.type !== "sign-in") return json({ status: "refused" }, 400)
        const now = Date.now()
        const address = server.requestIP(request)?.address ?? "unknown"
        const emailRate = serverState.otpRate.get("email:" + email) ?? { windowAt: now, count: 0, lastSent: 0 }
        const ipRate = serverState.otpRate.get("ip:" + address) ?? { windowAt: now, count: 0, lastSent: 0 }
        for (const rate of [emailRate, ipRate]) if (now - rate.windowAt >= 60_000) { rate.windowAt = now; rate.count = 0 }
        const allowed = emailRate.count < 5 && now - emailRate.lastSent >= 30_000 && ipRate.count < 20
        if (allowed) {
          emailRate.count++
          emailRate.lastSent = now
          ipRate.count++
          serverState.otpRate.set("email:" + email, emailRate)
          serverState.otpRate.set("ip:" + address, ipRate)
        }
        if (serverState.otpRate.size > 4096) {
          for (const [key, rate] of serverState.otpRate) if (now - rate.windowAt >= 60_000) serverState.otpRate.delete(key)
          while (serverState.otpRate.size > 4096) serverState.otpRate.delete(serverState.otpRate.keys().next().value!)
        }
        if (!allowed) return json({ status: "limited" }, 429, { "retry-after": "30" })
        if (allowed && userByEmail.has(email)) {
          const code = String(randomInt(100000, 1000000))
          serverState.otps.set(email, { code, expires: Date.now() + 5 * 60_000 })
          options.onOtp?.({ email, code })
        }
        return json({ success: true })
      }

      if (path === "/api/auth/sign-in/email-otp" && request.method === "POST") {
        if (request.headers.get("content-type") !== "application/json") return denied(415)
        const body = await boundedJson(request, 1024)
        const email = typeof body?.email === "string" ? body.email.trim().toLowerCase() : ""
        const otp = typeof body?.otp === "string" ? body.otp : ""
        const challenge = serverState.otps.get(email)
        serverState.otps.delete(email)
        if (!/^\d{6}$/.test(otp) || !challenge || challenge.expires < Date.now() || !timingSafeEqual(Buffer.from(otp), Buffer.from(challenge.code))) return json({ status: "refused" }, 401)
        const member = userByEmail.get(email)!
        const id = randomBytes(32).toString("base64url")
        const expires = Date.now() + sessionLifetime * 1000
        serverState.sessions.set(id, { id, pin: randomBytes(24).toString("base64url"), userId: member.id, workspaceId: null, expires })
        return json({ success: true }, 200, { "set-cookie": cookieHeader(id, sessionLifetime, secureCookie) })
      }

      if (path === "/api/auth/sign-out" && request.method === "POST") {
        if (!session) return denied(401)
        if (request.headers.get("x-norn-session") !== session.pin) return json({ status: "stale" }, 409)
        serverState.sessions.delete(session.id)
        return json({ success: true }, 200, { "set-cookie": cookieHeader("", 0, secureCookie) })
      }

      if (path === "/api/me" && request.method === "GET") {
        if (!activeUser) return denied(401)
        const assignees = workspace && userRoles.includes("supervisor")
          ? options.users.filter(user => user.id !== activeUser.id && Object.hasOwn(user.workspaceRoles, workspace.id) &&
            user.workspaceRoles[workspace.id]?.includes("cashier"))
            .map(user => ({ id: user.id, name: user.name }))
          : []
        return json({
          user: { id: activeUser.id, name: activeUser.name, email: activeUser.email },
          organization: workspace ? { id: workspace.id, name: workspace.name, role: "member" } : null,
          environmentId: workspace?.environmentId ?? null,
          roles: userRoles,
          practice: workspace?.practice ?? false,
          operations: true,
          revision: options.revision(),
          sessionPin: session!.pin,
          assignees,
          ...(workspace && options.pages ? { operationPages: options.pages(workspace.id) } : {}),
        })
      }

      if (path === "/api/workspaces" && request.method === "GET") {
        if (!activeUser || !session) return denied(401)
        return json({ workspaces: options.workspaces.filter(item => Object.hasOwn(activeUser.workspaceRoles, item.id)).map(item =>
          ({ id: item.id, name: item.name, practice: item.practice, active: item.id === session.workspaceId })) })
      }

      const activate = /^\/api\/workspaces\/([^/]+)\/activate$/.exec(path)
      if (activate && request.method === "POST") {
        if (!activeUser || !session) return denied(401)
        if (request.headers.get("x-norn-session") !== session.pin) return json({ status: "stale" }, 409)
        const id = activate[1]!
        if (!safeSegment(id)) return denied(404)
        const next = workspaceById.get(id)
        if (!next || !Object.hasOwn(activeUser.workspaceRoles, id)) return denied(404)
        session.workspaceId = id
        session.pin = randomBytes(24).toString("base64url")
        return json({ activeOrganizationId: id })
      }

      if (path.startsWith("/api/host/")) {
        if (!activeUser || !workspace || !session) return denied(401)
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
        const cell = serverState.cells.get(workspace.id)
        if (!cell) return json({ status: "unavailable" }, 503)
        const endpoint = path.slice("/api/host".length)
        if (!allowedNativeRoute(request.method, endpoint)) return denied(404)
        if (!userRoles.length) return denied(403)
        const currentPin = session.pin
        const currentRoles = JSON.stringify(userRoles)
        const stillCurrent = () => session.expires > Date.now() && serverState.sessions.get(session.id) === session &&
          userById.get(session.userId) === activeUser && session.workspaceId === workspace.id && session.pin === currentPin &&
          options.revision() === currentRevision && Object.hasOwn(activeUser.workspaceRoles, workspace.id) &&
          JSON.stringify(activeUser.workspaceRoles[workspace.id]) === currentRoles
        const headers = forwardHeaders(request)
        const body = ["GET", "HEAD"].includes(request.method) ? undefined : await boundedBytes(request, 1_048_576)
        if (body === null) return denied(413)
        if (!stillCurrent()) return json({ status: "stale" }, 409)
        const latestBearer = signJwt(privateKey, issuer, workspace, activeUser, userRoles, tokenLifetime)
        headers.set("authorization", "Bearer " + latestBearer)
        const response = await fetch(cell.origin + endpoint + url.search, {
          method: request.method,
          headers,
          body: ["GET", "HEAD"].includes(request.method) ? undefined : body,
          redirect: "error",
          signal: AbortSignal.timeout(10_000),
        }).catch(() => null)
        if (!response) return json({ status: "unavailable" }, 503)
        if (!stillCurrent()) {
          await response.body?.cancel()
          return json({ status: "stale" }, 409)
        }
        const resultHeaders = new Headers(response.headers)
        resultHeaders.set("cache-control", "no-store")
        resultHeaders.delete("set-cookie")
        return new Response(response.body, { status: response.status, headers: resultHeaders })
      }

      if (path.startsWith("/api/")) return denied(404)
      if (request.method !== "GET" && request.method !== "HEAD") return denied(405)
      const found = await fileBody(path, assets)
      const extension = /(?:^|\/)[^/]+\.[A-Za-z0-9]{2,8}$/.test(path)
      const fallback = path === "/" || (found === null && !extension && /^\/operations(?:\/[a-z][a-z0-9-]*(?:\/records\/[A-Za-z0-9_-]+)?)?$/.test(path))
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
      serverState.cells.set(workspace.id, await launchCell(options, workspace, issuer, binary))
    }
  } catch (error) {
    const cells = [...serverState.cells.values()]
    for (const cell of cells) cell.child.kill()
    server.stop(true)
    await Promise.all(cells.map(cell => cell.child.exited))
    throw error
  }

  return {
    url: issuer,
    revision: options.revision(),
    close: async () => {
      server.stop(true)
      for (const cell of serverState.cells.values()) cell.child.kill()
      await Promise.all([...serverState.cells.values()].map(cell => cell.child.exited))
      serverState.cells.clear()
      serverState.sessions.clear()
    },
  }
}
