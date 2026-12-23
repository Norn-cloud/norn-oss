import { ownedProcess } from "../../../tools/norn-ts/src/owned-process.ts"
import { createPublicKey, generateKeyPairSync } from "node:crypto"
import { businessClock, confirmedMembers, selectedCashier, userSubject, workToken, type MemberClaims, type WorkClaims } from "./work-identity.ts"
import { followsTableRules } from "./native-cli.ts"
import { canRevealVersion, cellWrites, inspectReveal, inspectSourceVersion, revealTarget } from "./work-reveals.ts"
import { FormRefusal, Stopped, Unpublished } from "./studio-form-errors.ts"
import { readCatalog, studioRuntime, type StudioRuntime } from "./studio-runtime.ts"
import { installedReports, type ReportIndex } from "./installed-reports.ts"
import { validKey } from "../exact/pipeline.ts"
import type { WorkPage } from "../exact/work-pages.ts"
import { shownApps } from "../exact/work-generated.ts"
import { sourceView } from "./source-access.ts"
import { appletFiles, fittedApplets, openPages, pageProblems } from "./applet-files.ts"
import { hostedProject } from "./hosted-project.ts"
import { eligiblePeople, localizeModel, memberLabels, memberModel, ownedModel, unknownIcons, type AppletSpec } from "../exact/generated-model.ts"
import { decodeStrict, recordCreateCommandSchema } from "../exact/studio-schema.ts"
import type { StudioAccess } from "./studio-project.ts"
import { readSources, type FirstRoles } from "./source-modules.ts"
import { sampleSessions } from "./operations-sample.ts"
import { membershipReader, type Membership, type Standing } from "./workspace-membership.ts"
import { startPath } from "../exact/work-start.ts"
import { workStart } from "./work-start.ts"
import { changeSignals } from "./work-changed.ts"
import { acceptsBrotli, packedName } from "./pack-text.ts"
import { builtScripts, scriptSources } from "./script-policy.ts"
import { MembershipChanged, studioSession, type StudioService, type StudioSession } from "./studio-session.ts"
import { chmod, lstat, mkdir, readFile, readdir, realpath, writeFile } from "node:fs/promises"
import { isAbsolute, join, relative, resolve, sep } from "node:path"
import { homedir } from "node:os"

const audience = "norn-cell"
const json = (body: unknown, status = 200, headers: HeadersInit = {}) =>
  Response.json(body, { status, headers: { "cache-control": "no-store", "cross-origin-resource-policy": "same-origin", "x-content-type-options": "nosniff", ...headers } })
const earlyLimit = 7_000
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
  note?: string
  noteArabic?: string
  opens?: boolean
  workspaceRoles: Record<string, string[]>
}

export type OperationsWorkspace = {
  id: string
  name: string
  names?: Record<string, string>
  environmentId: string
  practice: boolean
  sourcePaths: Record<string, string>
  studio?: StudioAccess
  firstRoles?: FirstRoles
  seedRoles?: FirstRoles
  membership?: Membership
}

export type OperationsHostOptions = {
  home: string
  serviceOnly?: boolean
  assets?: string
  definitions?: string
  users: OperationsHostUser[]
  workspaces: OperationsWorkspace[]
  revision: () => string
  pages?: (workspaceId: string, roles:readonly string[]) => readonly WorkPage[]
  identity: { kind: "sample" } | ({ kind: "studio" } & StudioService)
  host?: string
  port?: number
  origins?: readonly string[]
  signOut?: string
  root?: string
  binary?: string
  tokenLifetimeSeconds?: number
  publishWaitSeconds?: number
}

type Admission = Standing | "changing"
type Enter = (workspace: OperationsWorkspace | null, session: StudioSession, ahead: boolean) => Admission | Promise<Admission>
const turnedAway = (standing: Exclude<Admission, "active">) => standing === "inactive" ? json({ status: "inactive" }, 403)
  : standing === "changing" ? json({ status: "stale" }, 409) : json({ status: "unavailable" }, 503)

type Cell = { origin: string; child: ReturnType<typeof Bun.spawn> }

function tokenClaims(issuer: string, workspace: OperationsWorkspace, session: StudioSession, roles: string[], now: number, lifetime: number): MemberClaims {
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

function signJwt(privateKey: string, issuer: string, workspace: OperationsWorkspace, session: StudioSession, roles: string[], lifetime: number, definitions = false) {
  const now = Math.floor(Date.now() / 1000)
  const claims: WorkClaims = tokenClaims(issuer, workspace, session, roles, now, lifetime)
  if (definitions) claims.norn.role = "admin"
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
  for (const [namespace, source] of workspace.studio ? [] : Object.entries(workspace.sourcePaths)) {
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

function allowedNativeRoute(method: string, path: string) {
  if (method === "GET") return /^\/v1\/(?:definitions|defs|labels|objects\/[^/]+(?:\/[^/]+(?:\/lineage)?)?|views\/[^/]+)$/.test(path)
  if (method !== "POST") return false
  return /^\/v2\/actions\/[A-Za-z0-9._~-]+(?:\/(?:capability|accept-review|review|preflight|definitions|snapshot|apply-capacity))?$/.test(path) ||
    /^\/v1\/views\/[A-Za-z0-9._~-]+\/decision$/.test(path) ||
    /^\/v1\/objects\/[^/]+\/[^/]+(?::reveal|\/reveal)$/.test(path)
}

const studioAddress = /^\/studio(?:\/(?:[A-Za-z][A-Za-z-]*|company\/[a-z]+(?:\/[^/]{1,240})?|apps\/(?:object%2F)?[A-Za-z][A-Za-z0-9_-]*\/[a-z]+(?:\/[^/]{1,240})?))?$/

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
  const child = ownedProcess([binary, "serve", "--base", "foundation", "--org", workspace.id, "--env", workspace.environmentId, "--bind", "127.0.0.1:0",
    ...(workspace.studio ? [] : ["--source", sources]), "--data-dir", data, "--oidc-issuer", issuer], {
    env: { HOME: root, XDG_CACHE_HOME: join(root, "cache"), PATH: process.env.PATH ?? "/usr/bin:/bin", RUSTUP_TOOLCHAIN: "1.100.0",
      MALLOC_ARENA_MAX: process.env.MALLOC_ARENA_MAX ?? "1" },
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

const iconsWarned=new Set<string>()
export function warnIcons(file:string,applet:unknown) {
  const icons=unknownIcons(applet)
  if (!icons.length || iconsWarned.has(file)) return
  iconsWarned.add(file)
  console.warn(`${file}: these icon names are not known, so a default icon is shown: ${icons.join(", ")}`)
}

export async function runOperationsHost(options: OperationsHostOptions) {
  const host = options.host ?? "127.0.0.1"
  if (options.workspaces.some(workspace => workspace.membership && !workspace.studio)) throw Error("Only a managed company can follow its own role records")
  if (options.workspaces.some(workspace => workspace.seedRoles && (!workspace.studio || !workspace.practice || options.identity.kind !== "sample"))) throw Error("Only a sample company can hold roles for its seed")
  const port = options.port ?? 8791
  if (host !== "127.0.0.1") throw Error("Work host is loopback only")
  if (!Number.isInteger(port) || port < 0 || port > 65535) throw Error("Invalid operations host port")
  const publishWaitSeconds = options.publishWaitSeconds ?? 20
  if (!Number.isInteger(publishWaitSeconds) || publishWaitSeconds < 20 || publishWaitSeconds > 300) throw Error("Wait between 20 and 300 seconds for a publication")
  const studio = options.identity.kind === "studio" ? options.identity : null
  const shared = studio ? studioSession(studio) : null
  const origins = options.origins
  if (origins && (studio || !origins.length || origins.some(origin => {
    const parsed = URL.canParse(origin) ? new URL(origin) : null
    return parsed?.origin !== origin || (parsed.protocol !== "https:" && (parsed.protocol !== "http:" || parsed.hostname !== "127.0.0.1"))
  }))) throw Error("List the sample's browser addresses as https or loopback origins")
  const signOut = options.signOut === undefined ? null : URL.canParse(options.signOut) ? new URL(options.signOut) : undefined
  if (signOut === undefined || (signOut && (!origins?.includes(signOut.origin) || signOut.href !== options.signOut || !/^\/[a-z][a-z0-9/-]*$/.test(signOut.pathname) || signOut.search || signOut.hash)))
    throw Error("Give the sign-out address in full, at one of the sample's browser addresses")
  const mount = studio ? "/work/" : options.root ?? "/"
  if (!/^\/(?:[a-z0-9-]+\/)?$/.test(mount) || (studio && options.root)) throw Error("Mount the sample at / or at one folder such as /demo/")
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
        (workspace.studio ? (!options.definitions ||
          options.users.some(u => Object.hasOwn(u.workspaceRoles,workspace.id))) : !Object.keys(workspace.sourcePaths).length || workspace.firstRoles)))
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

  const sample = options.identity.kind === "sample" ? sampleSessions(userById, workspaceById, mount, join(root, "sample-sessions.json")) : null
  const readSession = async (request: Request, readPin?: string | null) =>
    shared ? shared(request, readPin) : sample!.read(request)
  const reserve = cellWrites()
  const cells = new Map<string, Cell>()
  const runtimes = new Map<string, StudioRuntime>()
  const standings = new Map<string, (user: string) => Promise<Standing>>()
  const standingOf = async (workspace: OperationsWorkspace, user: string): Promise<Admission> => {
    if (!workspace.membership) return "active"
    const standing = await standings.get(workspace.id)?.(user) ?? "unknown"
    return standing !== "active" && runtimes.get(workspace.id)?.blocked() ? "changing" : standing
  }
  const admitted = async (answer: (enter: Enter) => Promise<Response>) => {
    let check: { ask: () => Promise<Admission>; since: number; standing: Promise<Admission>; ahead: boolean } | undefined
    const response = await answer((workspace, session, ahead) => {
      if (!workspace?.membership) return "active"
      const ask = () => standingOf(workspace, session.user.id)
      check = { ask, since: performance.now(), standing: ask(), ahead }
      return ahead ? "active" : check.standing
    })
    if (!check) return response
    const first = await check.standing
    if (first !== "active" && !check.ahead) return response
    const standing = first === "active" && performance.now() - check.since > 250 ? await check.ask() : first
    if (standing === "active") return response
    await response.body?.cancel()
    return turnedAway(standing)
  }
  let issuer = ""
  const tokenLifetime = Math.min(300, Math.max(30, options.tokenLifetimeSeconds ?? 240))
  const binary = options.binary ?? Bun.which("norn") ?? join(homedir(), ".local/bin/norn")
  const versionedReveal = canRevealVersion(binary), tableRules = followsTableRules(binary)
  let reports:ReturnType<typeof installedReports>
  const samples=new Map<string,{key:string;index:ReportIndex}>()
  const installedModels=new Map<string,Promise<{artifacts:unknown[];applets:AppletSpec[]}>>()
  const applets=(workspace:OperationsWorkspace,artifacts:unknown[]) => {
    const files=appletFiles(Object.values(workspace.sourcePaths)), {specs,problems}=fittedApplets(files,artifacts)
    for (const {file,raw} of files) warnIcons(file,raw)
    for (const problem of problems) console.warn(workspace.id+": "+problem+". That part of the page is left out.")
    return specs
  }
  const installedModel=(workspace:OperationsWorkspace,session:Parameters<typeof signJwt>[3],revision:string,origin:string) => {
    const key=JSON.stringify([workspace.id,revision,origin])
    let entry=installedModels.get(key)
    if (!entry) {
      const reader=signJwt(privateKey,issuer,workspace,session,[],30,true)
      entry=readCatalog(origin,workspace,reader).then(async catalog => ({artifacts:catalog.artifacts,applets:applets(workspace,catalog.artifacts)}))
      if (installedModels.size>16) installedModels.clear()
      installedModels.set(key,entry)
      entry.catch(error => {
        console.error(error instanceof Error ? error.message : error)
        installedModels.delete(key)
      })
    }
    return entry.catch(() => null)
  }
  const start = workStart()
  const signals = changeSignals()
  const server = Bun.serve({
    hostname: host,
    port,
    idleTimeout: 60,
    maxRequestBodySize: 1_048_576,
    fetch: (request): Promise<Response> => admitted(async enter => {
      const url = new URL(request.url)
      const requestHost = request.headers.get("host")
      const browserOrigin = studio?.origin ?? (origins ? origins.find(origin => new URL(origin).host === requestHost) : issuer)
      if (requestHost === new URL(issuer).host && request.method === "GET") {
        if (url.pathname === "/.well-known/openid-configuration")
          return json({ issuer, jwks_uri: issuer + "/.well-known/jwks.json", response_types_supported: [], subject_types_supported: ["public"], id_token_signing_alg_values_supported: ["RS256"] })
        if (url.pathname === "/.well-known/jwks.json") return json(jwks)
      }
      if (sample && !origins && requestHost === "localhost:" + new URL(issuer).port && request.method === "GET" && !url.pathname.startsWith("/api/"))
        return Response.redirect(issuer + url.pathname, 307)
      if (!browserOrigin || requestHost !== new URL(browserOrigin).host) return denied(421)
      if (options.serviceOnly && !url.pathname.startsWith("/work/api/")) return denied(404)
      if (url.pathname + "/" === mount) return Response.redirect(browserOrigin + mount, 308)
      if (!url.pathname.startsWith(mount)) return denied(404)
      const path = url.pathname.slice(mount.length - 1)
      const maxBody = request.headers.get("content-length")
      if (maxBody && Number(maxBody) > 1_048_576) return denied(413)
      if (path.startsWith("/api/")) {
        const origin = request.headers.get("origin")
        const site = request.headers.get("sec-fetch-site")
        if ((origin !== null && origin !== browserOrigin) || (site !== null && site !== "same-origin") ||
            (!["GET", "HEAD"].includes(request.method) && !sameOrigin(request, browserOrigin))) return denied()
      }

      const signOutPath = signOut?.origin === browserOrigin ? signOut.pathname : ""
      const local = sample?.handle(request, path, browserOrigin.startsWith("https:"), signOutPath)
      if (local) return local
      if (sample && path === startPath && request.method === "GET") {
        const locale = url.searchParams.get("locale") ?? "en"
        if (!/^[A-Za-z]{2,3}(?:-[A-Za-z0-9]{2,8}){0,3}$/.test(locale)) return denied(400)
        const early = await Promise.race([Bun.sleep(earlyLimit), start(async (inner, init) => {
          const headers = new Headers(init.headers)
          for (const name of ["host", "cookie", "sec-fetch-site"]) {
            const value = request.headers.get(name)
            if (value !== null) headers.set(name, value)
          }
          return server.fetch(new Request(url.origin + mount.slice(0, -1) + inner, { headers }))
        }, locale)])
        return early ? json(early) : json({ status: "unavailable" }, 503)
      }
      const profile = path === "/api/me" && request.method === "GET"
      const gateway = path.startsWith("/api/host/")
      const authoring = path === "/api/studio"
      const modelRead = ["/api/work/model","/api/work/labels","/api/work/people","/api/work/changed"].includes(path) && request.method === "GET"
      if (path.startsWith("/api/") && !profile && !gateway && !authoring && !modelRead) return denied(404)
      const bodyBytes = (gateway || authoring) && request.method === "POST" ? await boundedBytes(request, 1_048_576) : undefined
      if (bodyBytes === null) return denied(413)
      const readPin = gateway && request.method === "GET" ? request.headers.get("x-norn-session") : null
      let session: StudioSession | null = null
      if (profile || gateway || authoring || modelRead) {
        try { session = await readSession(request, modelRead ? request.headers.get("x-norn-session") : readPin) }
        catch (error) { return denied(error instanceof MembershipChanged ? 403 : 503) }
        if (!session) return denied(401)
      }
      const activeUser = session && userById.get(session.user.id)
      const assigned = session?.organization && workspaceById.get(session.organization.id)
      const workspace = assigned && assigned.environmentId === session?.environmentId ? assigned : null
      const standing = session ? await enter(workspace, session, modelRead || (gateway && request.method === "GET")) : "active"
      const organization = session?.organization && { ...session.organization, ...workspace?.names ? { names: workspace.names } : {} }
      if (standing === "inactive" && profile && session) return json({ user: session.user, organization, environmentId: session.environmentId,
        sessionPin: session.pin, practice: workspace?.practice ?? false, operations: true, accessRecord: workspace?.membership?.record ?? "", roles: [], standing })
      if (standing !== "active") return turnedAway(standing)
      const runtime = workspace && runtimes.get(workspace.id)
      if (workspace?.studio && !runtime) return json({status:"unavailable"},503)
      const managed = runtime && session ? runtime.context(session) : null
      const userRoles = managed?.roles ?? (workspace && activeUser && !runtime && Object.hasOwn(activeUser.workspaceRoles, workspace.id)
        ? activeUser.workspaceRoles[workspace.id] ?? [] : [])
      const currentRoles = JSON.stringify(userRoles)
      const currentRevision = managed?.revision ?? options.revision()
      const currentPin = session?.pin
      const sameAccount = async () => {
        if (!activeUser || !workspace) return false
        const latest = await readSession(request, readPin).catch(() => null)
        return latest?.pin === currentPin && latest?.user.id === activeUser.id &&
          latest.organization?.id === workspace.id && latest.environmentId === workspace.environmentId &&
          (request.method === "GET" || await standingOf(workspace, activeUser.id) === "active")
      }
      if (authoring) {
        if (!runtime || !managed?.editor || !session) return denied(403)
        if (!["GET","POST"].includes(request.method)) return denied(405)
        if (request.headers.get("x-norn-session") !== currentPin) return json({status:"stale"},409)
        if (request.method === "POST" && request.headers.get("content-type") !== "application/json") return denied(415)
        try {
          const result = await runtime.handle(session,url,bodyBytes,sameAccount,async () => {
            const installed = await installedModel(assigned!,session,currentRevision,managed.origin)
            const locale = url.searchParams.get("locale") ?? "en"
            return installed && {source:sourceView(installed.artifacts,installed.applets,locale),
              seen:roles => shownApps(ownedModel(localizeModel(memberModel(installed.artifacts,roles,currentRevision,installed.applets),
                memberLabels(installed.artifacts,roles,currentRevision,"",locale,installed.applets).labels),managed.modules))}
          })
          if (!await sameAccount()) return json({status:"stale"},409)
          return json(result)
        } catch (error) {
          const message = error instanceof Error ? error.message : "The change could not be completed."
          return json({ok:false,message:message.slice(0,800),field:error instanceof FormRefusal ? error.field : "",outcome:error instanceof Unpublished ? error.outcome : "",checks:error instanceof Stopped && error.open ? [error.open] : []},422)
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
        if (runtime) {
          const now=runtime.context(session)
          return now?.revision===currentRevision && JSON.stringify(now.roles)===currentRoles
        }
        return options.revision()===currentRevision && Object.hasOwn(activeUser.workspaceRoles,workspace.id) &&
          JSON.stringify(activeUser.workspaceRoles[workspace.id])===currentRoles
      }
      const member=(installed:{artifacts:unknown[];applets:AppletSpec[]})=>{
        const model=memberModel(installed.artifacts,userRoles,currentRevision,installed.applets)
        return managed ? ownedModel(model,managed.modules) : model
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
          organization,
          environmentId: session.environmentId,
          roles: userRoles,
          practice: managed?.testing || (workspace?.practice ?? false),
          operations: true,
          accessRecord: workspace?.membership?.record ?? "",
          versionedReveal,
          revision: currentRevision,
          sessionPin: session.pin,
          ...(signOutPath ? {signOutPath} : {}),
          ...(activeUser && workspace && userRoles.length ? {
            principal:userSubject(managed?.person.id ?? activeUser.id).principal,
            clock:businessClock(managed?.timezone ?? "UTC"),
            ...(managed && !managed.modules.length ? {} : {memberModel:true}),
          } : {}),
          assignees:assignees?.map(({id,name}) => ({principal:userSubject(id).principal,name})),
          ...(managed ? { studio:!!managed.editor, workCatalog:managed.catalog, testing:managed.testing ? managed.person : null } : {}),
          operationPages: currentPages(),
          ...(pages===null ? {viewPagesUnavailable:true} : pages.length ? {viewPages:pages} : {}),
        })
      }

      if (modelRead && session) {
        if (!activeUser || !workspace || !userRoles.length) return denied(403)
        if (blocked()) return json({status:"stale"},409)
        if (request.headers.get("x-norn-session") !== session.pin || request.headers.get("x-norn-revision") !== currentRevision)
          return json({status:"stale"},409)
        const origin = managed?.origin ?? cells.get(workspace.id)?.origin
        if (!origin) return json({status:"unavailable"},503)
        if (path === "/api/work/changed") {
          const since=url.searchParams.get("since") ?? "", reader=managed?.testing ? { ...session, user:{...session.user,id:managed.person.id} } : session
          if (!/^[A-Za-z0-9_.-]{0,64}$/.test(since)) return denied(400)
          const standing=() => runtime ? runtime.standing(session) : String(releaseCurrent()), entered=standing()
          if (!releaseCurrent()) return json({status:"stale"},409)
          const person=JSON.stringify([origin,workspace.id,workspace.environmentId,reader.user.id])
          const answer=await signals.wait({
            tabs:browserOrigin.startsWith("https:") ? 16 : 4,person,session:session.pin,key:JSON.stringify([person,session.pin,currentRevision,currentRoles]),origin,
            scope:new URLSearchParams({orgId:workspace.id,environmentId:workspace.environmentId}).toString(),
            types:async () => {
              const found=await installedModel(workspace,session,currentRevision,origin)
              if (!found) throw Error("Model unavailable")
              return member(found).objects.map(object => object.type).filter(type => !managed || managed.allowed("/v1/objects/"+type))
            },
            bearer:() => signJwt(privateKey,issuer,workspace,reader,userRoles,tokenLifetime),
          },since,request.signal,{steady:() => standing()===entered,confirm:async () => await sameAccount() && releaseCurrent()})
          if (answer.status===200) return json({format:"norn-work-changed/1",mark:answer.mark,whole:answer.whole,apart:answer.apart,changed:answer.changed})
          if (answer.status===409) return json({status:"stale"},409)
          return new Response(null,{status:answer.status,headers:{"cache-control":"no-store","retry-after":answer.status===429 ? "20" : "15"}})
        }
        const installed=await installedModel(workspace,session,currentRevision,origin)
        if (!installed) return denied(503)
        if (!await sameAccount() || !releaseCurrent()) return json({status:"stale"},409)
        if (path === "/api/work/labels") {
          const area=url.searchParams.get("area") ?? "", locale=url.searchParams.get("locale") ?? ""
          if (!/^(?:[a-z][a-z0-9_]{0,63})?$/.test(area) || !/^[A-Za-z]{2,3}(?:-[A-Za-z0-9]{2,8}){0,3}$/.test(locale)) return denied(400)
          return json(memberLabels(installed.artifacts,userRoles,currentRevision,area,locale,installed.applets))
        }
        if (path === "/api/work/people") {
          if (managed && !managed.modules.length) return denied(404)
          const ids=url.searchParams.getAll("id")
          if (ids.length) {
            if (ids.length>40 || ids.some(id => id.length>256)) return denied(400)
            const members=new Map((managed?.members ?? options.users.filter(user => Object.hasOwn(user.workspaceRoles,workspace.id))).map(user => [userSubject(user.id).principal as string,user.name]))
            return json({format:"norn-member-names/1",revision:currentRevision,names:Object.fromEntries(ids.flatMap(id => members.has(id) ? [[id,members.get(id)!]] : []))})
          }
          const action=url.searchParams.get("action") ?? ""
          const members=managed?.members ?? options.users.filter(user => Object.hasOwn(user.workspaceRoles,workspace.id))
            .map(user => ({id:user.id,name:user.name,roles:user.workspaceRoles[workspace.id]!}))
          const eligible=eligiblePeople(installed.artifacts,userRoles,action,members)
          if (!eligible) return denied(403)
          const people:Record<string,{id:string;name:string}[]>={}
          for (const [key,candidates] of Object.entries(eligible)) {
            const confirmed=studio ? await confirmedMembers(studio,request,session,candidates,privateKey).catch(() => null) : candidates
            if (!confirmed) return denied(503)
            people[key]=confirmed.map(person => ({id:userSubject(person.id).principal,name:person.name}))
          }
          if (!await sameAccount() || !releaseCurrent()) return json({status:"stale"},409)
          return json({format:"norn-member-people/1",revision:currentRevision,action,people})
        }
        const model=member(installed)
        return json(runtime && !managed?.testing ? {...model,valueLimits:runtime.valueLimits(model)} : model)
      }

      if (gateway) {
        if (!activeUser || !workspace || !session) return denied(403)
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
        if (!allowedNativeRoute(request.method, endpoint) || (managed && !managed.modules.length && /\/(?:decision|apply-capacity)$/.test(endpoint))) return denied(404)
        if (!userRoles.length) return denied(403)
        if (blocked()) return json({status:"stale"},409)
        const planned = /^\/v1\/views\/([^/]+)(?:\/decision)?$/.exec(endpoint) ?? /^\/v2\/actions\/([^/]+)\/apply-capacity$/.exec(endpoint)
        const plans = planned && (!managed || managed.modules.length) ? await installedModel(workspace,session,currentRevision,cell.origin)
          .then(installed => installed ? member(installed).decisions : null) : []
        if (!plans) return denied(503)
        const plannedView = plans.some(plan => planned?.[1] === plan.view)
        if (endpoint.endsWith("/decision") && !plannedView) return denied(404)
        if (endpoint.endsWith("/apply-capacity") && !plans.some(plan => plan.canApply && planned?.[1] === plan.action)) return denied(403)
        if (endpoint.startsWith("/v1/views/") && !plannedView) {
          const links=(widget:{view:string})=>endpoint==="/v1/views/"+widget.view
          if (!currentPages().some(page=>page.widgets?.some(links))) {
            const pages=await viewPages().catch(()=>null)
            if (!releaseCurrent()) return json({status:"stale"},409)
            if (!pages) return denied(503)
            if (!pages.some(page=>page.widgets.some(links))) return denied(403)
          }
        } else if (runtime && !plannedView && !managed?.allowed(endpoint)) return denied(403)
        const stillCurrent=async ()=>await sameAccount() && releaseCurrent()
        const headers = forwardHeaders(request)
        const actor = managed?.testing ? { ...session, user:{...session.user,id:managed.person.id} } : session
        const latestBearer = signJwt(privateKey, issuer, workspace, actor, userRoles, tokenLifetime)
        headers.set("authorization", "Bearer " + latestBearer)
        const origin = managed?.origin ?? cell.origin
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
          if (request.method === "POST" && !managed?.testing) done = runtime?.beginWrite(!endpoint.endsWith("/preflight"))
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
          resultHeaders.set("x-content-type-options", "nosniff")
          resultHeaders.delete("set-cookie")
          return new Response(response.body, { status: response.status, headers: resultHeaders })
        } finally { done?.(); release?.() }
      }

      if (request.method !== "GET" && request.method !== "HEAD") return denied(405)
      if (!assets) return denied(404)
      const found = await fileBody(path, assets)
      const extension = /(?:^|\/)[^/]+\.[A-Za-z0-9]{2,8}$/.test(path)
      const fallback = path === "/" || path === "/my-work" || (found === null && (studioAddress.test(path) || (!extension && /^\/apps(?:\/[a-z][a-z0-9-]*(?:\/records\/[A-Za-z0-9_-]+)?)?$/.test(path))))
      const body = found ?? (fallback ? await fileBody("/", assets) : null)
      if (!body) return denied(404)
      const ext = fallback ? "html" : path.slice(path.lastIndexOf(".") + 1).toLowerCase()
      const type = ({ html: "text/html; charset=utf-8", js: "text/javascript; charset=utf-8", mjs: "text/javascript; charset=utf-8", css: "text/css; charset=utf-8", svg: "image/svg+xml", png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", webp: "image/webp", woff2: "font/woff2", ttf: "font/ttf", wasm: "application/wasm", json: "application/json" } as Record<string, string>)[ext] ?? "application/octet-stream"
      const person = ext === "html" ? sample?.opened(request, browserOrigin.startsWith("https:")) : ""
      const packable = found ? packedName(path) : ""
      const packed = packable && acceptsBrotli(request.headers.get("accept-encoding")) ? await fileBody(packable, assets) : null
      return new Response(request.method === "HEAD" ? null : packed ?? body, { headers: { ...packed ? { "content-encoding": "br" } : {}, ...packable ? { vary: "Accept-Encoding" } : {}, ...(person ? { "set-cookie": person } : {}), "content-type": type, "x-content-type-options": "nosniff", "referrer-policy": "same-origin", "cross-origin-resource-policy": "same-origin", "cache-control": ext === "html" ? "no-store" : "private, max-age=3600", "content-security-policy": "default-src 'self'; script-src " + scriptSources(ext === "html" ? builtScripts(assets) : []) + "; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; frame-ancestors 'none'" } })
    }),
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
      if (workspace.studio) {
        const recovery: StudioSession = {
          user:{id:"studio-recovery",name:"Studio",email:""}, organization:null,
          environmentId:workspace.environmentId,amr:"password",pin:"",
        }
        const files = appletFiles(Object.values(workspace.sourcePaths))
        const runtime = await studioRuntime({
          pageProblems:(artifacts,people) => pageProblems(files,artifacts,people),
          openPages:(artifacts,roles) => openPages(files,artifacts,roles),
          applets:artifacts => applets(workspace,artifacts),
          sources:await readSources(workspace.sourcePaths),firstRoles:workspace.firstRoles ?? {},seedRoles:workspace.seedRoles ?? {},publishWaitSeconds,tableRules,
          root,dir:definitions!,target:workspace,users:options.users,authority:workspace.studio,origin:cell.origin,reports,
          signAs:(session,id,roles) => signJwt(privateKey,issuer,workspace,{...session,user:{...session.user,id}},roles,tokenLifetime),
          sign:session => signJwt(privateKey,issuer,workspace,session ?? recovery,[],30,true),
          launch:async home => {
            const trial = await launchCell({...options,home},workspace,issuer,binary)
            return { origin:trial.origin,close:async () => { trial.child.kill(); await trial.child.exited } }
          },
        })
        runtimes.set(workspace.id,runtime)
        if (workspace.membership) standings.set(workspace.id, await membershipReader({
          membership:workspace.membership,origin:cell.origin,release:runtime.release,
          scope:new URLSearchParams({orgId:workspace.id,environmentId:workspace.environmentId}).toString(),
          definitions:async () => (await readCatalog(cell.origin,workspace,signJwt(privateKey,issuer,workspace,recovery,[],30,true))).artifacts,
          token:(roles,seconds) => signJwt(privateKey,issuer,workspace,recovery,roles,seconds),
        }))
      }
    }
  } catch (error) {
    signals.close()
    await Promise.all([...runtimes.values()].map(runtime => runtime.close()))
    for (const cell of cells.values()) cell.child.kill()
    server.stop(true)
    await Promise.all([...cells.values()].map(cell => cell.child.exited))
    project?.close()
    throw error
  }

  return {
    url: issuer,
    revision: options.revision(),
    ended: Promise.race([...cells.values()].map(cell => cell.child.exited)),
    close: async () => {
      signals.close()
      server.stop(true)
      await Promise.all([...runtimes.values()].map(runtime => runtime.close()))
      for (const cell of cells.values()) cell.child.kill()
      await Promise.all([...cells.values()].map(cell => cell.child.exited))
      cells.clear()
      project?.close()
      sample?.clear()
    },
  }
}
