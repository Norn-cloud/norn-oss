import { createHash, createPublicKey, generateKeyPairSync } from "node:crypto"
import { invalidRoomRoute, roomClaims, roomCommand, roomPrefix, roomRoute, type RoomDirectory } from "./studio-rooms-host.ts"
import { businessClock, confirmedMembers, selectedCashier, userSubject, workToken } from "./work-identity.ts"
import { canRevealVersion, cellWrites, inspectReveal, inspectSourceVersion, revealTarget, revealedViews } from "./work-reveals.ts"
import { readCatalog, studioRuntime, type StudioRuntime } from "./studio-runtime.ts"
import { installedReports, type ReportIndex } from "./installed-reports.ts"
import { studioRooms, type RoomAccess } from "./studio-room-host.ts"
import { validKey } from "../exact/pipeline.ts"
import type { WorkPage } from "../exact/work-pages.ts"
import { hostedProject } from "./hosted-project.ts"
import { decodeStrict, recordCreateCommandSchema } from "../exact/studio-schema.ts"
import type { StudioAccess } from "./studio-project.ts"
import { liveAssembly } from "./studio-live-assembly.ts"
import { scopedPath } from "../exact/installed.ts"
import { sampleSessions, samplePin, sampleTopics, sampleViews, type SampleSend } from "./operations-sample.ts"
import { connectLive, liveGateway, livePath, type LiveConnection, type LiveGrant } from "./live-gateway.ts"
import { suggestIntent, type IntentClassifier } from "./studio-intent-host.ts"
import { type EmbedQuery, disclosedActivity, overdueActions, searchDirectory, studioEvents } from "./studio-live-bridge.ts"
import { MembershipChanged, studioSession, type StudioService, type StudioSession } from "./studio-session.ts"
import { chmod, lstat, mkdir, readFile, readdir, realpath, writeFile } from "node:fs/promises"
import { isAbsolute, join, relative, resolve, sep } from "node:path"
import { homedir } from "node:os"

const audience = "norn-cell"
const json = (body: unknown, status = 200, headers: HeadersInit = {}) =>
  Response.json(body, { status, headers: { "cache-control": "no-store", "cross-origin-resource-policy": "same-origin", ...headers } })
const denied = (status = 403) => new Response(null, { status, headers: { "cache-control": "no-store" } })
const safeSegment = (value: string, limit = 64) =>
  typeof value === "string" && value.length <= limit && /^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(value) && !value.includes("..")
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
  rooms?: RoomDirectory
  studio?: StudioAccess
}

export type OperationsHostOptions = {
  home: string
  serviceOnly?: boolean
  roomAccess?: RoomAccess
  collaboration?: boolean
  assets?: string
  definitions?: string
  users: OperationsHostUser[]
  workspaces: OperationsWorkspace[]
  revision: () => string
  pages?: (workspaceId: string, roles:readonly string[]) => readonly WorkPage[]
  identity: { kind: "sample" } | ({ kind: "studio" } & StudioService)
  host?: string
  port?: number
  binary?: string
  searchEnabled?: boolean
  embedQuery?: (scope:{org:string;environment:string;actor:string}) => EmbedQuery | undefined
  classifier?: IntentClassifier
  tokenLifetimeSeconds?: number
}

type Cell = { origin: string; child: ReturnType<typeof Bun.spawn> }

function tokenClaims(issuer: string, workspace: OperationsWorkspace, session: StudioSession, roles: string[], now: number, lifetime: number) {
  const subject = userSubject(session.user.id)
  return {
    iss: issuer,
    aud: audience,
    sub: subject.sub,
    iat: now,
    exp: now + lifetime,
    norn: {
      kind: subject.kind,
      org: workspace.id,
      env: workspace.environmentId,
      role: "member",
      amr: session.amr,
      domainRoles: roles,
    },
  }
}

function signJwt(privateKey: string, issuer: string, workspace: OperationsWorkspace, session: StudioSession, roles: string[], lifetime: number, definitions = false, rooms?: ReturnType<typeof roomClaims>) {
  const now = Math.floor(Date.now() / 1000)
  const claims = tokenClaims(issuer, workspace, session, roles, now, lifetime)
  if (definitions) claims.norn.role = "admin"
  if (rooms) Object.assign(claims.norn,{attributes:rooms.attributes,domainRoles:rooms.roles})
  return workToken(privateKey,claims)
}

export function workspaceBinding(workspace:OperationsWorkspace,authority:string) {
  return JSON.stringify({ authority, id: workspace.id, environmentId: workspace.environmentId, practice: workspace.practice, ...(workspace.studio ? {managed:true} : {}) })
}

async function bindWorkspace(data: string, workspace: OperationsWorkspace, authority: string) {
  await mkdir(data, { recursive: true, mode: 0o700 })
  if (await realpath(data) !== data) throw Error("Use a private cell directory without symbolic links")
  const binding = workspaceBinding(workspace,authority)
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
      throw Error(authority==="sample" ? "The sample source changed. Stop the old sample and run bun work.js copy-demo PREVIOUS NEW_DIRECTORY to check compatibility." :
        "The installed domain changed. Migrate the cell before updating the source.")
  }
  if (files.size) throw Error("Unexpected installed sources. Migrate the cell before removing an app.")
  return dir
}

const openViews = "/v1/views/reveal"

function allowedNativeRoute(method: string, path: string) {
  if (method === "GET") return /^\/v1\/(?:definitions|defs|labels|objects\/[^/]+(?:\/[^/]+)?|views\/[^/]+)$/.test(path)
  if (method !== "POST") return false
  return /^\/v2\/actions\/[A-Za-z0-9._~-]+(?:\/(?:capability|accept-review|open-review|review|preflight|definitions|snapshot))?$/.test(path) ||
    /^\/v1\/objects\/[^/]+\/[^/]+(?::reveal|\/reveal)$/.test(path) || path === openViews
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
  const child = Bun.spawn([binary, "serve", "--base", "foundation", "--org", workspace.id, "--env", workspace.environmentId, "--bind", "127.0.0.1:0",
    ...(workspace.studio ? [] : ["--source", sources]), "--data-dir", data, "--oidc-issuer", issuer], {
    env: { ...(options.searchEnabled ? {NORN_SEARCH_ENABLED:"true"} : {}), HOME: root, XDG_CACHE_HOME: join(root, "cache"), PATH: process.env.PATH ?? "/usr/bin:/bin", RUSTUP_TOOLCHAIN: "1.100.0" },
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
  if (options.serviceOnly ? !studio || options.assets !== undefined : !options.assets || !isAbsolute(options.assets))
    throw Error("Use the signed-in service without web assets, or supply an absolute web directory")
  const assets = options.assets
  if (!isAbsolute(root) || !options.users.length || !options.workspaces.length) throw Error("Invalid operations host configuration")
  const workspaceById = new Map(options.workspaces.map(value => [value.id, value]))
  const userById = new Map(options.users.map(value => [value.id, value]))
  if (workspaceById.size !== options.workspaces.length || userById.size !== options.users.length ||
      options.users.some(user => !safeSegment(user.id) || !user.name ||
        Object.entries(user.workspaceRoles).some(([id, roles]) => !workspaceById.has(id) || !Array.isArray(roles) || !roles.length ||
          new Set(roles).size !== roles.length || roles.some(role => typeof role !== "string" || !/^[a-z][a-z0-9._-]{0,63}$/.test(role)))) ||
      options.workspaces.some(workspace => !safeSegment(workspace.id,128) || !safeSegment(workspace.environmentId) ||
        !workspace.name || typeof workspace.practice !== "boolean" ||
        (workspace.studio ? (!options.definitions || !!Object.keys(workspace.sourcePaths).length ||
          options.users.some(u => Object.hasOwn(u.workspaceRoles,workspace.id))) : !Object.keys(workspace.sourcePaths).length)))
    throw Error("Invalid operations host identity registry")

  for (const workspace of options.workspaces) {
    if (!workspace.rooms) continue
    if (!workspace.studio && !Object.hasOwn(workspace.sourcePaths,"rooms")) throw Error("Missing room definitions")
    for (const id of Object.keys(workspace.rooms)) {
      const user = userById.get(id)
      if (!user || !(workspace.studio?.members.includes(id) || Object.hasOwn(user.workspaceRoles,workspace.id)))
        throw Error("Unknown room member")
      roomClaims(workspace.rooms,id)
    }
  }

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
  const reserve = cellWrites()
  const cells = new Map<string, Cell>()
  const runtimes = new Map<string, StudioRuntime>()
  let issuer = ""
  const tokenLifetime = Math.min(300, Math.max(30, options.tokenLifetimeSeconds ?? 240))
  const binary = options.binary ?? Bun.which("norn") ?? join(homedir(), ".local/bin/norn")
  const versionedReveal = canRevealVersion(binary)
  let reports:ReturnType<typeof installedReports>
  const samples=new Map<string,{key:string;index:ReportIndex}>()
  const pinHost = options.roomAccess ? studioRooms(root,options.roomAccess) : null
  let assembly:Awaited<ReturnType<typeof liveAssembly>> | undefined
  const startup = Promise.withResolvers<boolean>()
  const server = Bun.serve<LiveConnection>({
    hostname: host,
    port,
    idleTimeout: 60,
    maxRequestBodySize: 1_048_576,
    websocket: liveGateway,
    async fetch(received, listener) {
      const request = received.headers.get("upgrade") === null ? received : new Request(received.url, { headers: received.headers })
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
      if (options.serviceOnly && !url.pathname.startsWith("/work/api/")) return denied(404)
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

      if (sample && options.collaboration && !await startup.promise) return denied(503)
      const local = sample?.handle(request, path)
      if (local) return local
      const profile = path === "/api/me" && request.method === "GET"
      const gateway = path.startsWith("/api/host/")
      const authoring = path === "/api/studio"
      if (path.startsWith("/api/") && !profile && !gateway && !authoring) return denied(404)
      let bodyBytes = (gateway || authoring) && request.method === "POST" ? await boundedBytes(request, 1_048_576) : undefined
      if (bodyBytes === null) return denied(413)
      const live = path === "/api/host" + livePath && request.method === "GET" && request.headers.get("upgrade")?.toLowerCase() === "websocket"
      if (live && request.headers.get("origin") !== browserOrigin) return denied()
      const pinOf = (name: "session" | "revision") => live ? url.searchParams.get(name) : request.headers.get("x-norn-" + name)
      const readPin = gateway && request.method === "GET" ? pinOf("session") : null
      let session: StudioSession | null = null
      if (profile || gateway || authoring) {
        try { session = await readSession(request, readPin) }
        catch (error) { return denied(error instanceof MembershipChanged ? 403 : 503) }
        if (!session && sample && profile && request.headers.get("x-norn-session-projection")==="1") return denied(204)
        if (!session) return denied(401)
      }
      const activeUser = session && userById.get(session.user.id)
      const assigned = session?.organization && workspaceById.get(session.organization.id)
      const workspace = assigned && assigned.environmentId === session?.environmentId ? assigned : null
      const runtime = workspace && runtimes.get(workspace.id)
      const managed = runtime && session ? runtime.context(session) : null
      const baseRoles = managed?.roles ?? (workspace && activeUser && !runtime && Object.hasOwn(activeUser.workspaceRoles, workspace.id)
        ? activeUser.workspaceRoles[workspace.id] ?? [] : [])
      const assignments = () => workspace && activeUser && (runtime ? managed?.roomsInstalled : baseRoles.length)
        ? roomClaims(workspace.rooms,activeUser.id) : undefined
      let rooms
      try { rooms = assignments() } catch { return denied() }
      const userRoles = baseRoles.length ? baseRoles : rooms?.roles ?? []
      const currentRoles = JSON.stringify(baseRoles)
      const releaseRevision = managed?.revision ?? options.revision()
      const currentRevision = rooms ? releaseRevision + "." + rooms.revision : releaseRevision
      const currentPin = session?.pin
      const sameAccount = async () => {
        if (!activeUser || !workspace) return false
        const latest = await readSession(request, readPin).catch(() => null)
        return latest?.pin === currentPin && latest?.user.id === activeUser.id &&
          latest.organization?.id === workspace.id && latest.environmentId === workspace.environmentId
      }
      if (authoring) {
        if (!runtime || !managed?.editor || !session) return denied(403)
        if (!["GET","POST"].includes(request.method)) return denied(405)
        if (request.headers.get("x-norn-session") !== currentPin) return json({status:"stale"},409)
        if (request.method === "POST" && request.headers.get("content-type") !== "application/json") return denied(415)
        try {
          const result = await runtime.handle(session,url,bodyBytes,sameAccount)
          if (!await sameAccount()) return json({status:"stale"},409)
          return json(result)
        } catch (error) {
          const message = error instanceof Error ? error.message : "The change could not be completed."
          return json({ok:false,message:message.slice(0,800)},422)
        }
      }
      const cashiers = async () => {
        if (!session || !workspace || !activeUser) return []
        const candidates = managed?.assignees ?? (!runtime && userRoles.includes("supervisor")
          ? options.users.filter(user => user.id !== activeUser.id && Object.hasOwn(user.workspaceRoles, workspace.id) &&
            user.workspaceRoles[workspace.id]?.includes("cashier"))
            .map(user => ({ id: user.id, name: user.name }))
          : [])
        return studio ? confirmedMembers(studio,request,session,candidates,privateKey).catch(() => undefined) : candidates
      }
      const currentPages=() => managed?.pages ??
        (workspace && userRoles.length && options.pages ? options.pages(workspace.id,userRoles) : [])
      const blocked=()=>runtime?.blocked() && !managed?.testing
      const releaseCurrent=()=>{
        if (!session || !workspace || !activeUser || blocked()) return false
        try { if (assignments()?.revision !== rooms?.revision) return false } catch { return false }
        if (runtime) {
          const now=runtime.context(session)
          return now?.revision===releaseRevision && JSON.stringify(now.roles)===currentRoles
        }
        return options.revision()===releaseRevision && Object.hasOwn(activeUser.workspaceRoles,workspace.id) &&
          JSON.stringify(activeUser.workspaceRoles[workspace.id])===currentRoles
      }
      const viewPages=async ()=>{
        if (!reports || !activeUser || !workspace || !session || !userRoles.length) return []
        if (runtime) return managed?.viewPages ?? []
        const cell=cells.get(workspace.id)
        if (!cell) throw Error("Workspace not ready")
        const key=JSON.stringify([activeUser.id,currentRevision,currentPin,currentRoles])
        const cached=samples.get(workspace.id)
        if (cached?.key===key) return cached.index.select(userRoles)
        const token=signJwt(privateKey,issuer,workspace,session,userRoles,tokenLifetime)
        const catalog=await readCatalog(cell.origin,workspace,token)
        const index=reports(workspace,catalog.artifacts,catalog.receiptSha256,currentPages())
        if (releaseCurrent()) samples.set(workspace.id,{key,index})
        return index.select(userRoles)
      }
      if (profile && session) {
        if (blocked()) return json({status:"stale"},409)
        const pages=await viewPages().catch(()=>null)
        const assignees = await cashiers()
        if ((reports && userRoles.length) || assignees?.length) {
          if (!await sameAccount()) return denied(403)
          if (!releaseCurrent()) return json({status:"stale"},409)
        }
        return json({
          user: session.user,
          organization: session.organization,
          environmentId: session.environmentId,
          roles: userRoles,
          practice: managed?.testing || (workspace?.practice ?? false),
          operations: true,
          versionedReveal,
          ...(rooms ? {rooms:{...(assembly && workspace?.id===samplePin.orgId && rooms.attributes.room_memberships?.includes(samplePin.room) ? {live:samplePin.room,topics:sampleTopics} : {}),prefix:roomPrefix(session.user.id),grants:rooms.attributes}} : {}),
          searchEnabled: options.searchEnabled === true,
          ...(options.classifier ? {classifierEnabled:true} : {}),
          revision: currentRevision,
          sessionPin: session.pin,
          ...(activeUser && workspace && userRoles.length ? {
            principal:userSubject(managed?.person.id ?? activeUser.id).principal,
            clock:businessClock(managed?.timezone ?? "UTC"),
          } : {}),
          assignees:assignees?.map(({id,name}) => ({principal:userSubject(id).principal,name})),
          ...(managed ? { studio:!!managed.editor, workCatalog:managed.catalog, testing:managed.testing ? managed.person : null } : {}),
          operationPages: currentPages(),
          ...(pages===null ? {viewPagesUnavailable:true} : pages.length ? {viewPages:pages} : {}),
        })
      }

      if (gateway) {
        if (!activeUser || !workspace || !session) return denied(403)
        const revisionPin = pinOf("revision")
        const sessionPin = pinOf("session")
        const events = path === "/api/host" + livePath && request.method === "GET" && request.headers.get("accept") === "text/event-stream"
        const activity = path === "/api/host/v1/activity" && request.method === "GET"
        const pinned = activity || events || live || revisionPin !== null || sessionPin !== null
        if ((pinned && (revisionPin !== currentRevision || sessionPin !== session.pin)) ||
            (!["GET", "HEAD"].includes(request.method) && !pinned))
          return json({ status: "stale" }, 409)
        const scoped = (query: URLSearchParams) => {
          const queryOrg = query.getAll("orgId")
          const queryEnv = query.getAll("environmentId")
          return queryOrg.length === 1 && queryEnv.length === 1 && queryOrg[0] === workspace.id && queryEnv[0] === workspace.environmentId
        }
        if (!scoped(url.searchParams)) return denied()
        const cell = cells.get(workspace.id)
        if (!cell) return json({ status: "unavailable" }, 503)
        const endpoint = path.slice("/api/host".length)
        const pinRequest = pinHost && endpoint.startsWith("/v1/rooms/")
        const search = request.method === "POST" && endpoint === "/v2/search/query" && options.searchEnabled === true
        const suggest = request.method === "POST" && endpoint === "/v1/intent/suggest" && options.classifier
        if (!activity && !events && !live && !pinRequest && !suggest && !search && !allowedNativeRoute(request.method, endpoint)) return denied(404)
        if (!userRoles.length) return denied(403)
        if (blocked()) return json({status:"stale"},409)
        let roomRequest = roomRoute(endpoint)
        const recordActivity = activity && (url.searchParams.has("page") || url.searchParams.has("record"))
        if (recordActivity) {
          if (url.searchParams.getAll("page").length !== 1 || url.searchParams.getAll("record").length !== 1 ||
              url.searchParams.has("objectType") || url.searchParams.has("id")) return denied()
        } else if (activity) {
          const types = url.searchParams.getAll("objectType")
          if (types.length !== 1 || !/^[a-z][a-z0-9_]*[.][A-Z][A-Za-z0-9_]*$/.test(types[0]!)) return denied()
          const target = "/v1/objects/"+types[0]
          if (invalidRoomRoute(target)) return denied()
          roomRequest = roomRoute(target)
          if (roomRequest ? !rooms : runtime && !managed?.allowed(target)) return denied()
        }
        if (roomRoute(endpoint) && request.method === "POST") {
          if (!rooms || request.headers.get("content-type")?.split(";")[0] !== "application/json") return denied()
          bodyBytes = roomCommand(endpoint,activeUser.id,bodyBytes)
          if (!bodyBytes) return denied()
        }
        const collaboration = assembly && workspace.id===samplePin.orgId && rooms?.attributes.room_memberships?.includes(samplePin.room)
        const refusedRead = async (endpoint: string,extra:readonly {widgets:readonly {view:string}[]}[]=[]) => {
          if (roomRoute(endpoint)) return !live && rooms && pinned ? null : denied()
          if (invalidRoomRoute(endpoint)) return denied()
          if (endpoint.startsWith("/v1/views/")) {
            const links=(widget:{view:string})=>endpoint==="/v1/views/"+widget.view
            if (![...currentPages(),...extra].some(page=>page.widgets?.some(links))) {
              const pages=await viewPages().catch(()=>null)
              if (!releaseCurrent()) return json({status:"stale"},409)
              if (!pages) return denied(503)
              if (!pages.some(page=>page.widgets.some(links))) return denied(403)
            }
          } else if (runtime && !managed?.allowed(endpoint)) return denied(403)
          return null
        }
        const stillCurrent=async ()=>await sameAccount() && releaseCurrent()
        const principal = {org:workspace.id,environment:workspace.environmentId,
          actor:userSubject(managed?.person.id ?? activeUser.id).principal}
        if (suggest) {
          if (!bodyBytes || request.headers.get("content-type") !== "application/json") return denied(400)
          return suggestIntent(suggest,principal,currentPages(),baseRoles,bodyBytes,stillCurrent)
        }
        if (pinRequest && pinHost) {
          if (!pinned || live || managed?.testing) return denied(403)
          const bearer = signJwt(privateKey,issuer,workspace,session,userRoles,tokenLifetime)
          let mounted:ReturnType<typeof sampleViews> = []
          try {
            if (endpoint==="/v1/rooms/operations/stream") {
              if (!assembly || !collaboration || !await stillCurrent()) return denied()
              const actor = userSubject(activeUser.id).principal
              if (request.method==="GET") return json(assembly.snapshot(actor))
              if (!bodyBytes || request.headers.get("content-type")!=="application/json") return denied()
              const {op,value,version,key} = JSON.parse(new TextDecoder().decode(bodyBytes))
              if (typeof op!=="string" || typeof value!=="string" || !Number.isSafeInteger(version) ||
                  typeof key!=="string" || key.length>128 || !await stillCurrent()) return denied()
              const answer = await assembly.change(actor,op,value,version,key)
              return await stillCurrent() ? json(answer) : denied()
            }
            return await pinHost.handle(request,endpoint,bodyBytes,{
              actor:userSubject(activeUser.id).principal,roles:userRoles,current:stillCurrent,
              views:async ()=>{
                const catalog = await readCatalog(cell.origin,workspace,bearer)
                mounted = collaboration ? sampleViews(catalog.receiptSha256) : []
                return {catalog,pages:[...mounted,...await viewPages(),...currentPages().flatMap(({id,title,source,accent,definition,widgets})=>
                  widgets?.length ? [{id,title,source,accent,definition,widgets}] : [])]}
              },
              reader:{orgId:workspace.id,environmentId:workspace.environmentId,session:session.pin,revision:currentRevision,
                send:async (path,init)=>{
                  const target = new URL(path,cell.origin)
                  const route = target.pathname.slice("/api/host".length)
                  if (init.method!=="GET" || !target.pathname.startsWith("/api/host/v1/views/") ||
                      !allowedNativeRoute("GET",route) || !scoped(target.searchParams) || await refusedRead(route,mounted) ||
                      !await stillCurrent()) return denied(403)
                  return fetch(cell.origin+route+target.search,{headers:{authorization:"Bearer "+bearer},
                    cache:"no-store",redirect:"error",signal:AbortSignal.timeout(10000)})
                }},
            })
          } catch { return json({status:"refused"},409) }
        }
        if (live || events) {
          const reader = managed?.testing ? { ...session, user:{...session.user,id:managed.person.id} } : session
          const grant: LiveGrant = {
            origin: managed?.origin ?? cell.origin,
            search: "?" + new URLSearchParams({ orgId: workspace.id, environmentId: workspace.environmentId }),
            tokenSeconds: tokenLifetime,
            token: () => signJwt(privateKey, issuer, workspace, reader, baseRoles, tokenLifetime),
            current: releaseCurrent,
            confirmed: sameAccount,
            permits: async (path: string) => {
              const target = new URL(path, "http://cell")
              return allowedNativeRoute("GET", target.pathname) && scoped(target.searchParams) && await refusedRead(target.pathname) === null
            },
          }
          if (events) {
            const page = currentPages().find(item => item.id === url.searchParams.get("page"))
            const id = url.searchParams.get("record") ?? ""
            if (!page || id.length > 128 || id === "." || id === "..") return denied()
            const base = "/v1/objects/" + page.source
            const reads = id ? [{kind:"thread" as const, path:base + "/" + encodeURIComponent(id)}] :
              [{kind:"page" as const, path:base + "?limit=200"}]
            for (const read of reads) {
              if (!await grant.permits(read.path + (read.path.includes("?") ? "&" : "?") + grant.search.slice(1))) return denied()
            }
            if (!await stillCurrent()) return denied()
            return studioEvents(grant, {org:workspace.id, env:workspace.environmentId, revision:currentRevision, session:session.pin},
              reads, request.signal)
          }
          const connection = await connectLive(grant, request.headers.get("sec-websocket-protocol"))
          if (!connection) return json({ status: "unavailable" }, 503)
          const { upstream } = connection
          const current = await stillCurrent()
          const upgraded = current && listener.upgrade(received, {
            headers: upstream.protocol ? { "sec-websocket-protocol": upstream.protocol } : {},
            data: { ...grant, ...connection },
          })
          if (upgraded) return undefined
          upstream.close(1000)
          return current ? denied(400) : json({status:"stale"},409)
        }
        const asked = endpoint === openViews ? revealedViews(bodyBytes)?.map(view => "/v1/views/" + view) : [endpoint]
        if (!asked) return denied(400)
        for (const read of search || activity ? [] : asked) {
          const refusal = await refusedRead(read)
          if (refusal) return refusal
        }
        const headers = forwardHeaders(request)
        const actor = managed?.testing ? { ...session, user:{...session.user,id:managed.person.id} } : session
        const latestBearer = signJwt(privateKey, issuer, workspace, actor, baseRoles, tokenLifetime, false, roomRequest ? rooms : undefined)
        headers.set("authorization", "Bearer " + latestBearer)
        const origin = managed?.origin ?? cell.origin
        if (recordActivity) {
          const page = currentPages().find(item => item.id === url.searchParams.get("page"))
          const id = url.searchParams.get("record")
          if (!page || !id || id.length > 256 || await refusedRead("/v1/objects/" + page.source)) return denied()
          const scope = new URLSearchParams({orgId:workspace.id, environmentId:workspace.environmentId})
          const get = async (target:string) => {
            const response = await fetch(origin + target, {
              headers:{authorization:"Bearer " + latestBearer}, redirect:"error", signal:AbortSignal.timeout(5000),
            })
            if (!response.ok) {
              await response.body?.cancel()
              return null
            }
            return response.json()
          }
          const query = new URLSearchParams({objectType:page.source, id, limit:"40"})
          const permitted = new Set(page.bindings.filter(b => b.roles.some(role => userRoles.includes(role))).map(b => b.action))
          const timers = get("/v1/cell/timers?" + scope).then(data => overdueActions(data,permitted)).catch(() => null)
          const changes = await get("/v1/activity?" + scope + "&" + query)
            .then(data => disclosedActivity(data,page.source,id)).catch(() => null)
          const overdue = await timers
          if (!await stillCurrent()) return denied()
          return json({available:!!changes, entries:changes?.entries ?? [], partial:changes?.partial ?? false,
            timers:overdue?.timers ?? [], timersPartial:overdue?.partial ?? false, timersAvailable:!!overdue})
        }
        if (search) {
          if (!bodyBytes || request.headers.get("content-type") !== "application/json") return denied(400)
          const query = new URLSearchParams({orgId:workspace.id, environmentId:workspace.environmentId})
          return searchDirectory(bodyBytes, body => fetch(origin + endpoint + "?" + query, {
            method:"POST", headers:{authorization:"Bearer " + latestBearer, "content-type":"application/json"},
            body, redirect:"error", signal:AbortSignal.timeout(1000),
          }), path => !runtime || managed?.allowed(path) === true, stillCurrent, options.embedQuery?.(principal))
        }
        const target = request.method === "POST" ? revealTarget(endpoint) : null
        if (target && !versionedReveal) return denied(403)
        const registration = /^\/v2\/actions\/treasury\.register_account(?:\/|$)/.test(endpoint)
        const cashier = registration ? selectedCashier(bodyBytes) : undefined
        if (registration && (!cashier || !/^\/v2\/actions\/treasury\.register_account(?:\/preflight)?$/.test(endpoint) ||
          request.headers.get("content-type")?.split(";")[0]?.trim().toLowerCase() !== "application/json")) return denied(400)
        const sourceVersionHeader = request.headers.get("x-norn-source-version")
        const importApp = request.headers.get("x-norn-import-app")
        if ((sourceVersionHeader===null)!==(importApp===null)) return denied(400)
        const guardedAction = sourceVersionHeader !== null && request.method === "POST"
          ? /^\/v2\/actions\/([a-z][a-z0-9_]{0,63}\.create)$/.exec(endpoint) : null
        if (sourceVersionHeader !== null && (!guardedAction || !managed)) return denied(400)
        let sourceCheck: { type:string; id:string; version:number } | undefined
        if (sourceVersionHeader !== null && guardedAction && managed) {
          if (!/^[1-9]\d*$/.test(sourceVersionHeader) ||
              request.headers.get("content-type")?.split(";")[0]?.trim().toLowerCase() !== "application/json") return denied(400)
          const version = Number(sourceVersionHeader)
          if (!Number.isSafeInteger(version) || !bodyBytes) return denied(400)
          const projection=managed.catalog.apps.find(app=>app.id===importApp)
          const destination=managed.catalog.objects.find(object=>object.source===projection?.source)
          if (!projection?.feed || destination?.kind!=="records" || destination.source+".create"!==guardedAction[1]) return denied(403)
          const sourceProjection=managed.catalog.apps.find(app=>app.id===projection.feed!.app)
          const source=managed.catalog.objects.find(object=>object.source===sourceProjection?.source)
          if (source?.kind!=="records" || source.source===destination.source) return denied(403)
          let envelope
          try { envelope=decodeStrict(recordCreateCommandSchema(destination),JSON.parse(new TextDecoder().decode(bodyBytes))) }
          catch { return denied(400) }
          const recordId=envelope.ids.record
          if (!validKey(recordId) || envelope.input.reference!==recordId) return denied(400)
          const sourceType=source.source+".Record"
          const sourcePath = "/v1/objects/" + encodeURIComponent(sourceType) + "/" + encodeURIComponent(recordId)
          if (!managed.allowed(sourcePath)) return denied(403)
          sourceCheck = {type:sourceType,id:recordId,version}
        }
        const release = request.method === "POST" ? reserve(origin,!!target || !!sourceCheck) : undefined
        if (release === null) return json({status:"busy"},409)
        let done: (() => void) | undefined
        try {
          if (request.method === "POST" && !managed?.testing) done = runtime?.beginWrite()
          if (registration) {
            const eligible = await cashiers()
            if (!eligible) return denied(503)
            if (!eligible.some(person => userSubject(person.id).principal === cashier)) return denied(403)
            if (!await stillCurrent()) return json({status:"stale"},409)
          }
          if (target) {
            const status = await inspectReveal(origin,target,url.search,headers,bodyBytes).catch(() => 503)
            if (status !== 200) return denied(status)
            if (!await stillCurrent()) return json({status:"stale"},409)
          }
          if (sourceCheck) {
            if (!await stillCurrent()) return json({status:"stale"},409)
            const status = await inspectSourceVersion(origin,sourceCheck.type,sourceCheck.id,url.search,
              workspace.id + "/" + workspace.environmentId,sourceCheck.version,headers).catch(() => 503)
            if (status === 412) return json({code:"source.changed"},412)
            if (status !== 200) return denied(status)
            if (!await stillCurrent()) return json({status:"stale"},409)
          }
          const response = await fetch(origin + endpoint + url.search, {
            method: request.method,
            headers,
            ...(bodyBytes===undefined ? {} : {body:bodyBytes}),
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
        } finally { done?.(); release?.() }
      }

      if (request.method !== "GET" && request.method !== "HEAD") return denied(405)
      if (!assets) return denied(404)
      const found = await fileBody(path, assets)
      const extension = /(?:^|\/)[^/]+\.[A-Za-z0-9]{2,8}$/.test(path)
      const fallback = path === "/" || path === "/studio" || path === "/my-work" || (found === null && !extension && /^\/apps(?:\/[a-z][a-z0-9-]*(?:\/records\/[A-Za-z0-9_-]+)?)?$/.test(path))
      const body = found ?? (fallback ? await fileBody("/", assets) : null)
      if (!body) return denied(404)
      const ext = fallback ? "html" : path.slice(path.lastIndexOf(".") + 1).toLowerCase()
      const type = ({ html: "text/html; charset=utf-8", js: "text/javascript; charset=utf-8", mjs: "text/javascript; charset=utf-8", css: "text/css; charset=utf-8", svg: "image/svg+xml", png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", webp: "image/webp", woff2: "font/woff2", ttf: "font/ttf", wasm: "application/wasm", json: "application/json" } as Record<string, string>)[ext] ?? "application/octet-stream"
      const scriptHashes = ext === "html" ? Array.from(body.toString("utf8").matchAll(/<script(?: data-exact-scheme)?>([\s\S]*?)<\/script>/g),
        ([,source])=>" 'sha256-"+createHash("sha256").update(source!).digest("base64")+"'").join("") : ""
      return new Response(request.method === "HEAD" ? null : body, { headers: { "content-type": type, "x-content-type-options": "nosniff", "referrer-policy": "same-origin", "cross-origin-resource-policy": "same-origin", "cache-control": ext === "html" ? "no-store" : "private, max-age=3600", "content-security-policy": "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'" + scriptHashes + "; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; frame-ancestors 'none'" } })
    },
  })

  issuer = `http://${host}:${server.port}`
  let project: ReturnType<typeof hostedProject>
  try {
    if (studio && options.definitions) project=hostedProject(root,options.definitions,binary)
    const definitions=project?.dir ?? options.definitions
    if (definitions) reports=installedReports(definitions)
    for (const workspace of options.workspaces) {
      if (!Object.keys(workspace.sourcePaths).every(namespace => safeSegment(namespace))) throw Error("Invalid typed source registry")
      const cell = await launchCell(options,workspace,issuer,binary)
      cells.set(workspace.id,cell)
      if (sample && options.collaboration && pinHost && workspace.id===samplePin.orgId) {
        const query = new URLSearchParams({orgId:workspace.id,environmentId:workspace.environmentId}).toString()
        const send:SampleSend = (id,room)=>(path,init)=>{
          const person = userById.get(id)!
          const roles = person.workspaceRoles[workspace.id]!
          const session:StudioSession = {user:{id,name:person.name,email:""},organization:null,
            environmentId:workspace.environmentId,amr:"password",pin:""}
          const bearer = signJwt(privateKey,issuer,workspace,session,roles,tokenLifetime,false,
            room ? roomClaims(workspace.rooms,id) : undefined)
          const headers = new Headers(init.headers)
          headers.set("authorization","Bearer "+bearer)
          return fetch(cell.origin+scopedPath(path,query),{...init,headers,redirect:"error",signal:AbortSignal.timeout(10000)})
        }
        assembly = await liveAssembly(root,send,pinHost.connect("user:sam",samplePin),()=>reserve(cell.origin,true),options.revision)
      }
      if (workspace.studio) {
        const recovery: StudioSession = {
          user:{id:"studio-recovery",name:"Studio",email:""}, organization:null,
          environmentId:workspace.environmentId,amr:"password",pin:"",
        }
        const runtime = await studioRuntime({
          root,dir:definitions!,target:workspace,users:options.users,authority:workspace.studio,origin:cell.origin,reports,
          signAs:(session,id,roles) => signJwt(privateKey,issuer,workspace,{...session,user:{...session.user,id}},roles,tokenLifetime),
          sign:session => signJwt(privateKey,issuer,workspace,session ?? recovery,[],30,true),
          launch:async home => {
            const trial = await launchCell({...options,home},workspace,issuer,binary)
            return { origin:trial.origin,close:async () => { trial.child.kill(); await trial.child.exited } }
          },
        })
        runtimes.set(workspace.id,runtime)
      }
    }
    startup.resolve(true)
  } catch (error) {
    startup.resolve(false)
    await Promise.all([...runtimes.values()].map(runtime => runtime.close()))
    for (const cell of cells.values()) cell.child.kill()
    server.stop(true)
    await Promise.all([...cells.values()].map(cell => cell.child.exited))
    await assembly?.close()
    project?.close()
    pinHost?.close()
    throw error
  }

  return {
    url: issuer,
    revision: options.revision(),
    close: async () => {
      server.stop(true)
      await Promise.all([...runtimes.values()].map(runtime => runtime.close()))
      for (const cell of cells.values()) cell.child.kill()
      await Promise.all([...cells.values()].map(cell => cell.child.exited))
      cells.clear()
      await assembly?.close()
      project?.close()
      pinHost?.close()
      sample?.clear()
    },
  }
}
