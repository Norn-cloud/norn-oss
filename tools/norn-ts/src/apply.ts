import { currentProcess } from "./runtime-process.ts"
import { ValidationError } from "./validation.ts"
import { environment } from "./environment.ts"
import { Clock, Data, Effect, Option, Result, Schema } from "effect"
import { existsSync } from "./file-system.ts"
import type { RetainedDefinitionDoc } from "./native-compiler.ts"
import { loadChecker } from "./checker-abi.ts"
import { formatWitnessLines } from "./cli-diagnostic.ts"
import { bindSourceSchemas, checkPack, pendingSourceSchemas, type PackResult } from "./pack.ts"
import { isFetchableUrl, sanitizeUrlForDiagnostic, type FetchLike } from "./setup.ts"
import { loadInputPack, omittedLines, type OmittedDefinition } from "./worker.ts"

export const PLAN_PATH = "/v1/cell/definitions:plan"
export const APPLY_PATH = "/v1/cell/definitions:apply"
export const DEFAULT_HTTP_TIMEOUT_MS = 30_000
export const MAX_RESPONSE_BYTES = 16 * 1024 * 1024

interface DiagnosticDoc {
  readonly severity?: string
  readonly code?: string
  readonly message?: string
  readonly span?: { readonly pointer?: string }
  readonly witness?: unknown
}

interface RippleItemDoc {
  readonly impactKind?: string
  readonly artifactId?: string
  readonly kind?: string
  readonly via?: ReadonlyArray<string>
}

interface RippleReportDoc {
  readonly status?: string
  readonly reason?: string
  readonly budgetExceeded?: { readonly detail?: string }
  readonly ripples?: ReadonlyArray<RippleItemDoc>
}

interface PlanArtifactDoc {
  readonly artifactId?: string
  readonly kind?: string
  readonly fromVersion?: string
  readonly toVersion?: string
}

interface ApprovalDoc {
  readonly id?: string
  readonly unchanged?: boolean
  readonly fromRevision?: number
  readonly restatement?: unknown
  readonly restatementSha256?: string
}

interface Doc extends Record<string, unknown> {
  readonly diagnostics?: ReadonlyArray<DiagnosticDoc>
  readonly ripples?: ReadonlyArray<RippleItemDoc> | RippleReportDoc
  readonly rippleStatus?: string
  readonly rippleReason?: string
  readonly rippleBudgetExceeded?: { readonly detail?: string }
  readonly baseVersion?: number
  readonly nextVersion?: number
  readonly unchanged?: boolean
  readonly added?: ReadonlyArray<PlanArtifactDoc>
  readonly changed?: ReadonlyArray<PlanArtifactDoc>
  readonly same?: ReadonlyArray<string>
  readonly newObjectTypes?: ReadonlyArray<string>
  readonly checkedObjects?: number
  readonly code?: string
  readonly message?: string
  readonly explanation?: string
  readonly outcome?: string
  readonly definitionsVersion?: number
  readonly previousVersion?: number
  readonly receiptSha256?: string
  readonly commitSeq?: number
  readonly approvals?: ReadonlyArray<ApprovalDoc>
  readonly plan?: Doc
}

export interface Target {
  readonly url: string
  readonly org: string
  readonly env: string
  readonly headers: Readonly<Record<string, string>>
  readonly timeoutMs?: number
  readonly maxResponseBytes?: number
  readonly fetchImpl?: FetchLike
}

function sanitizeTargetUrlForDiagnostic(rawUrl: string): string {
  const valueResult = Result.try(() => {
    const parsed = new URL(rawUrl)
    const hadQuery = rawUrl.includes("?") || parsed.search !== ""
    const hadHash = rawUrl.includes("#") || parsed.hash !== ""
    parsed.search = ""
    parsed.hash = ""
    const base = sanitizeUrlForDiagnostic(parsed.toString())
    return `${base}${hadQuery ? "?<redacted>" : ""}${hadHash ? "#<redacted>" : ""}`
  })
  if (Result.isSuccess(valueResult)) return valueResult.success
  return "[malformed URL redacted]"
}

/**
 * Validate and normalize a target base URL for `norn plan|apply`.
 *
 * Rejects non-HTTP(S) schemes, URL userinfo, query strings (`?`), and
 * fragments (`#`) so appending API paths and query parameters cannot be
 * diverted or silently swallowed into an existing query or fragment.
 */
export function normalizeTargetUrl(rawUrl: string): string {
  return Result.getOrThrowWith(Result.gen(function* () {
    if (rawUrl.includes("?") || rawUrl.includes("#")) {
      return yield* Result.fail(new ValidationError(`refusing target URL with query or fragment: ${sanitizeTargetUrlForDiagnostic(rawUrl)}`))
    }
    let parsed: URL
    const parsedResult = Result.try(() => new URL(rawUrl))
    if (Result.isFailure(parsedResult)) {
      return yield* Result.fail(new ValidationError(`invalid target URL: ${sanitizeTargetUrlForDiagnostic(rawUrl)}`))
    } else { parsed = parsedResult.success }
    if (parsed.protocol !== "https:" && parsed.protocol !== "http:") {
      return yield* Result.fail(new ValidationError(`refusing target URL with unsupported protocol: ${sanitizeTargetUrlForDiagnostic(rawUrl)}`))
    }
    if (parsed.username !== "" || parsed.password !== "") {
      return yield* Result.fail(new ValidationError(`refusing target URL with embedded credentials: ${sanitizeTargetUrlForDiagnostic(rawUrl)}`))
    }
    if (parsed.hostname.length === 0 || parsed.search !== "" || parsed.hash !== "") {
      return yield* Result.fail(new ValidationError(`invalid target URL: ${sanitizeTargetUrlForDiagnostic(rawUrl)}`))
    }
    const cleanPath = parsed.pathname.replace(/\/+$/, "")
    return `${parsed.origin}${cleanPath}`
  }), error => error)
}

export function credentialsAllowed(url: string): boolean {
  if (url.includes("?") || url.includes("#")) return false
  if (!isFetchableUrl(url)) return false
  const valueResult = Result.try(() => {
    const parsed = new URL(url)
    return parsed.search === "" && parsed.hash === ""
  })
  if (Result.isSuccess(valueResult)) return valueResult.success
  return false
}

const COOKIE_MONTHS: Readonly<Record<string, number>> = {
  jan: 0,
  feb: 1,
  mar: 2,
  apr: 3,
  may: 4,
  jun: 5,
  jul: 6,
  aug: 7,
  sep: 8,
  oct: 9,
  nov: 10,
  dec: 11,
}

/**
 * Parse an RFC 6265 §5.1.1 cookie-date (`Expires` attribute value).
 *
 * Returns UTC epoch milliseconds, or `undefined` when the input does not match
 * the RFC 6265 grammar (for example `"0"` or `"not-a-date"`).
 */
export function parseCookieDate(input: string): number | undefined {
  // RFC 6265 §5.1.1 defines delimiter and non-delimiter strictly over OCTET (%x00-FF).
  // oxlint-disable-next-line no-control-regex -- RFC 6265 §5.1.1 OCTET range (%x00-FF).
  if (/[^\x00-\xff]/.test(input)) return undefined
  const tokens = input.split(/[\t\x20-\x2f\x3b-\x40\x5b-\x60\x7b-\x7e]+/).filter(Boolean)
  let hour: number | undefined
  let minute: number | undefined
  let second: number | undefined
  let dayOfMonth: number | undefined
  let month: number | undefined
  let year: number | undefined

  for (const token of tokens) {
    if (hour === undefined) {
      // oxlint-disable-next-line no-control-regex -- RFC 6265 §5.1.1 OCTET trailing match.
      const m = /^(\d{1,2}):(\d{1,2}):(\d{1,2})(?:\D[\x00-\xff]*)?$/.exec(token)
      if (m) {
        hour = Number(m[1])
        minute = Number(m[2])
        second = Number(m[3])
        continue
      }
    }
    if (dayOfMonth === undefined) {
      // oxlint-disable-next-line no-control-regex -- RFC 6265 §5.1.1 OCTET trailing match.
      const m = /^(\d{1,2})(?:\D[\x00-\xff]*)?$/.exec(token)
      if (m) {
        dayOfMonth = Number(m[1])
        continue
      }
    }
    if (month === undefined && token.length >= 3) {
      const key = token.slice(0, 3).toLowerCase()
      const parsedMonth = COOKIE_MONTHS[key]
      if (parsedMonth !== undefined) {
        month = parsedMonth
        continue
      }
    }
    if (year === undefined) {
      // oxlint-disable-next-line no-control-regex -- RFC 6265 §5.1.1 OCTET trailing match.
      const m = /^(\d{2,4})(?:\D[\x00-\xff]*)?$/.exec(token)
      if (m) {
        year = Number(m[1])
        continue
      }
    }
  }

  if (
    hour === undefined
    || minute === undefined
    || second === undefined
    || dayOfMonth === undefined
    || month === undefined
    || year === undefined
  ) {
    return undefined
  }
  if (year >= 70 && year <= 99) year += 1900
  else if (year >= 0 && year <= 69) year += 2000
  if (year < 1601 || dayOfMonth < 1 || dayOfMonth > 31 || hour > 23 || minute > 59 || second > 59) {
    return undefined
  }
  const utc = Date.UTC(year, month, dayOfMonth, hour, minute, second)
  const check = new Date(utc)
  if (
    check.getUTCFullYear() !== year
    || check.getUTCMonth() !== month
    || check.getUTCDate() !== dayOfMonth
  ) {
    return undefined
  }
  return utc
}

/**
 * Deduplicate `Set-Cookie` headers into a single `Cookie` request header using
 * RFC 6265 last-write-wins semantics per cookie name and honoring `Max-Age`
 * (precedence over `Expires`) and past `Expires` deletions.
 */
export function extractCookieHeader(setCookies: ReadonlyArray<string>, nowMs = Date.now()): string {
  const jar = new Map<string, string>()
  for (const raw of setCookies) {
    const parts = raw.split(";")
    const pair = parts[0]?.trim() ?? ""
    const eq = pair.indexOf("=")
    if (eq <= 0) continue
    const name = pair.slice(0, eq).trim()
    const value = pair.slice(eq + 1).trim()
    if (!name || /[\r\n]/.test(name) || /[\r\n]/.test(value)) continue
    let maxAgeExpired: boolean | undefined
    let expiresExpired = false
    for (const rawAttr of parts.slice(1)) {
      const attr = rawAttr.trim()
      if (!attr) continue
      const attrEq = attr.indexOf("=")
      if (attrEq <= 0) continue
      const attrName = attr.slice(0, attrEq).trim().toLowerCase()
      const attrValue = attr.slice(attrEq + 1).trim()
      if (attrName === "max-age" && /^-?\d+$/.test(attrValue)) {
        maxAgeExpired = Number(attrValue) <= 0
      } else if (attrName === "expires") {
        const parsed = parseCookieDate(attrValue)
        if (parsed !== undefined) {
          expiresExpired = parsed <= nowMs
        }
      }
    }
    const expired = maxAgeExpired !== undefined ? maxAgeExpired : expiresExpired
    if (expired) {
      jar.delete(name)
    } else {
      jar.set(name, value)
    }
  }
  return [...jar.entries()].map(([name, value]) => `${name}=${value}`).join("; ")
}

function cancelBodyWithoutWaiting(response: Response): void {
  const body = response.body
  if (!body) return
  Effect.runSync(Effect.ignore(Effect.try(() => { void body.cancel().catch(() => undefined) })))
}

class ResponseLimit extends Data.TaggedError("ResponseLimit")<{ message: string }> {}

export function readBoundedText(response: Response, limit: number, label: string, deadlineMs: number): Promise<string> {
  const oversized = () => new ResponseLimit({ message: `${label} response exceeds size limit (${limit} bytes)` })
  const timeout = () => new ResponseLimit({ message: `${label} timed out reading response` })
  return Effect.runPromise(Effect.gen(function* () {
    const declared = response.headers.get("content-length")?.trim()
    if (declared && /^\d+$/.test(declared) && Number(declared) > limit) {
      cancelBodyWithoutWaiting(response)
      return yield* oversized()
    }
    if (!response.body) return ""
    const reader = response.body.getReader()
    const decoder = new TextDecoder()
    return yield* Effect.gen(function* () {
      let size = 0
      let text = ""
      for (;;) {
        const remaining = deadlineMs - (yield* Clock.currentTimeMillis)
        if (remaining <= 0) return yield* timeout()
        const chunk = yield* Effect.timeoutOrElse(Effect.promise(() => reader.read()), {
          duration: remaining,
          orElse: timeout,
        })
        if (chunk.done) return text + decoder.decode()
        size += chunk.value.byteLength
        if (size > limit) return yield* oversized()
        text += decoder.decode(chunk.value, { stream: true })
      }
    }).pipe(
      Effect.onError(() => Effect.ignore(Effect.try(() => { void reader.cancel().catch(() => undefined) }))),
      Effect.ensuring(Effect.ignore(Effect.try(() => reader.releaseLock()))),
    )
  }))
}

function resolveHttpTimeout(timeoutMs?: number): number {
  return Result.getOrThrowWith(Result.gen(function* () {
    const value = timeoutMs ?? DEFAULT_HTTP_TIMEOUT_MS
    if (!Number.isFinite(value) || value <= 0) {
      return yield* Result.fail(new ValidationError(`invalid HTTP timeout (${value}ms)`))
    }
    return value
  }), error => error)
}

function resolveMaxResponseBytes(maxResponseBytes?: number): number {
  return Result.getOrThrowWith(Result.gen(function* () {
    const value = maxResponseBytes ?? MAX_RESPONSE_BYTES
    if (!Number.isSafeInteger(value) || value <= 0) {
      return yield* Result.fail(new ValidationError(`invalid max response size (${value} bytes)`))
    }
    return value
  }), error => error)
}

/** Sign in to Studio by email and password; the session cookie. */
class RemoteError extends Data.TaggedError("RemoteError")<{ message: string }> {}

const signIn = Effect.fnUntraced(function* (origin: string, email: string, password: string, timeoutMs = DEFAULT_HTTP_TIMEOUT_MS, send: typeof fetch = fetch) {
  const timeout = resolveHttpTimeout(timeoutMs)
  const response = yield* Effect.acquireRelease(Effect.promise(() => send(`${origin}/api/auth/sign-in/email`, {
    method: "POST", redirect: "manual",
    signal: AbortSignal.timeout(timeout),
    headers: { "content-type": "application/json", origin },
    body: JSON.stringify({ email, password }),
  })), answer => Effect.sync(() => cancelBodyWithoutWaiting(answer)))
  if (!response.ok) return yield* new RemoteError({ message: `Studio sign-in refused (${response.status})` })
  const cookieHeader = extractCookieHeader(response.headers.getSetCookie())
  if (cookieHeader.length === 0) return yield* new RemoteError({ message: "Studio sign-in returned no session" })
  return cookieHeader
})

export function post(target: Target, path: string, body?: unknown): Promise<{ status: number; document: Doc }> {
  return Effect.runPromise(Effect.gen(function* () {
    const baseUrl = normalizeTargetUrl(target.url)
    const timeout = resolveHttpTimeout(target.timeoutMs)
    const maxBytes = resolveMaxResponseBytes(target.maxResponseBytes)
    const fetchImpl = target.fetchImpl ?? fetch
    const deadline = (yield* Clock.currentTimeMillis) + timeout
    const query = new URLSearchParams({ orgId: target.org, environmentId: target.env })
    const response = yield* Effect.promise(() => fetchImpl(`${baseUrl}${path}?${query.toString()}`, {
      redirect: "manual",
      signal: AbortSignal.timeout(timeout),
      ...(body === undefined
        ? { method: "GET", headers: { accept: "application/json", ...target.headers } }
        : { method: "POST", headers: { "content-type": "application/json", accept: "application/json", ...target.headers }, body: JSON.stringify(body) }),
    }))
    if (response.status >= 300 && response.status < 400) {
      cancelBodyWithoutWaiting(response)
      return yield* new RemoteError({ message: `${path} answered with unexpected redirect (${response.status})` })
    }
    const text = yield* Effect.promise(() => readBoundedText(response, maxBytes, path, deadline))
    const document = yield* Effect.mapError(Schema.decodeUnknownEffect(Schema.fromJsonString(Schema.Unknown))(text),
      () => new RemoteError({ message: `${path} answered ${response.status} with a non-JSON body` }))
    return { status: response.status, document: document as Doc }
  }))
}

function diagnostics(document: Doc): string[] {
  const out: string[] = []
  for (const d of document.diagnostics ?? []) {
    out.push(`  ${d.severity} ${d.code}${d.span?.pointer ? ` at ${d.span.pointer}` : ""}: ${d.message}`)
    out.push(...formatWitnessLines(d.witness, "    "))
  }
  return out
}

function isRippleReport(value: ReadonlyArray<RippleItemDoc> | RippleReportDoc | undefined): value is RippleReportDoc {
  return Boolean(value && typeof value === "object" && !Array.isArray(value))
}

function rippleLines(plan: Doc): string[] {
  const renderList = (ripples: ReadonlyArray<RippleItemDoc>): string[] => {
    if (ripples.length === 0) return []
    return [
      `  transitive ripples (${ripples.length}):`,
      ...ripples.map((r: RippleItemDoc) => {
        const via = Array.isArray(r.via) && r.via.length > 0 ? ` via ${r.via.join(" -> ")}` : ""
        return `    [${r.impactKind}] ${r.artifactId} [${r.kind}]${via}`
      }),
    ]
  }
  if (isRippleReport(plan.ripples)) {
    const report = plan.ripples
    if (report.status === "unknown") {
      const detail = report.reason ?? report.budgetExceeded?.detail ?? "graph budget exceeded"
      return [`  ripples: UNKNOWN (${detail})`]
    }
    return renderList(Array.isArray(report.ripples) ? report.ripples : [])
  }
  if (plan.rippleStatus === "unknown") {
    const detail = plan.rippleReason ?? plan.rippleBudgetExceeded?.detail ?? "graph budget exceeded"
    return [`  ripples: UNKNOWN (${detail})`]
  }
  return renderList(Array.isArray(plan.ripples) ? plan.ripples : [])
}

function planSummary(plan: Doc): string {
  const lines = [`plan over revision ${plan.baseVersion} -> ${plan.nextVersion}${plan.unchanged ? " (unchanged: the pack is already installed)" : ""}`]
  for (const a of plan.added ?? []) lines.push(`  + ${a.artifactId} (${a.kind} ${a.toVersion})`)
  for (const a of plan.changed ?? []) lines.push(`  ~ ${a.artifactId} (${a.kind} ${a.fromVersion} -> ${a.toVersion})`)
  for (const id of plan.same ?? []) lines.push(`  = ${id}`)
  if ((plan.newObjectTypes ?? []).length > 0) lines.push(`  new types: ${(plan.newObjectTypes ?? []).join(", ")}`)
  lines.push(`  checked ${plan.checkedObjects} stored object(s) under the new laws`, ...rippleLines(plan), ...diagnostics(plan))
  return lines.join("\n")
}

function refusalSummary(status: number, refusal: Doc): string {
  return [`refused (${status}) ${refusal.code}: ${refusal.message}`, `  ${refusal.explanation ?? ""}`, ...diagnostics(refusal)].join("\n")
}

function appliedSummary(applied: Doc): string {
  const verb = applied.outcome === "unchanged" ? "unchanged: already at" : "installed"
  return `${verb} revision ${applied.definitionsVersion} over ${applied.previousVersion} (receipt sha256 ${applied.receiptSha256}, commit ${applied.commitSeq})`
}

/** The approval lines of a plan or apply: unchanged, or the words signed. */
function approvalLines(document: Doc, verb: "signs" | "signed"): string[] {
  return (document.approvals ?? []).map((a: ApprovalDoc) => a.unchanged
    ? `  = approval ${a.id} (unchanged)`
    : [`  + approval ${a.id}${a.fromRevision === undefined ? "" : ` over revision ${a.fromRevision}`}, ${verb}:`, ...String(a.restatement).split("\n").map((line) => `      ${line}`)].join("\n"))
}

export function change(target: Target, command: "plan" | "apply", artifacts: ReadonlyArray<unknown>, json: boolean, expectedVersion?: number, definitions: ReadonlyArray<RetainedDefinitionDoc> = [], omitted: ReadonlyArray<OmittedDefinition> = []): Promise<{ out: string[]; ok: boolean }> {
  return Effect.runPromise(Effect.gen(function* () {
    const out: string[] = json ? [] : omittedLines(omitted)
    const show = (status: number, document: Doc, summary: (d: Doc) => string) => {
      const ok = status >= 200 && status < 300
      out.push(json ? JSON.stringify(omitted.length > 0 ? { ...document, omittedDefinitions: omitted } : document) : ok ? summary(document) : refusalSummary(status, document))
      return ok
    }
    const approvals = definitions.map((definition) => ({ kind: definition.kind, id: definition.id, payload: definition.payload }))
    const body = (extra: ReadonlyMap<string, Record<string, unknown>>) => ({ artifacts, ...(approvals.length > 0 ? { approvals: approvals.map((approval) => ({ ...approval, ...extra.get(approval.id) })) } : {}) })
    let expected = expectedVersion
    let planned: Doc | undefined
    if (command === "plan" || expected === undefined || approvals.length > 0) {
      const plan = yield* Effect.promise(() => post(target, PLAN_PATH, body(new Map())))
      if (command === "plan" || !json || plan.status < 200 || plan.status >= 300) {
        const ok = show(plan.status, plan.document, (d) => [planSummary(d), ...approvalLines(d, "signs")].join("\n"))
        if (!ok || command === "plan") return { out, ok }
      }
      planned = plan.document
      expected ??= planned.baseVersion
      if (typeof expected !== "number") return yield* new RemoteError({ message: "the plan names no base revision" })
    }
    // Each approval is signed with the words the plan returned for it.
    const signed = new Map<string, Record<string, unknown>>((planned?.approvals ?? []).map((a: ApprovalDoc) =>
      [String(a.id), { expectedVersion: a.fromRevision ?? null, signoff: { restatementSha256: a.restatementSha256 } }]))
    const applied = yield* Effect.promise(() => post(target, APPLY_PATH, { ...body(signed), expectedVersion: expected }))
    return { out, ok: show(applied.status, applied.document, (d) => [appliedSummary(d), ...approvalLines(d.plan ?? {}, "signed")].join("\n")) }
  }))
}

/**
 * The pack `input` names, scoped to the target cell: a project directory (one
 * holding norn.json) is read by the shared project loader, exactly as `norn
 * dev` and `norn compile` read it (its manifest's sources, JSON artifacts and
 * definitions); any other directory or module compiles as a pack. `omitted`
 * names the project's source questions and dashboards, which are not sent.
 */
export function loadPack(input: string, scope: { readonly orgId: string; readonly environmentId: string }): { readonly pack: PackResult; readonly omitted: OmittedDefinition[] } {
  return loadInputPack(input, { scope, overrideProjectScope: true })
}

function option(args: ReadonlyArray<string>, name: string): string | undefined {
  const index = args.indexOf(name)
  const value = index < 0 ? undefined : args[index + 1]
  return value === undefined || value.startsWith("--") ? undefined : value
}

const USAGE = "usage: norn-ts plan|apply <pack-dir|file.ts> --url URL --org ID --env ID (--email EMAIL --password-env VAR | --token-env VAR) [--expected-version N] [--json]\n"

export function main(command: "plan" | "apply", args: ReadonlyArray<string>): Promise<number> {
  return Effect.runPromise(Effect.gen(function* () {
    const input = args[0]
    const rawUrl = option(args, "--url")
    const org = option(args, "--org")
    const env = option(args, "--env")
    if (!input || input.startsWith("--") || !rawUrl || !org || !env) { currentProcess().stderr.write(USAGE); return 2 }
    const normalized = Result.try(() => normalizeTargetUrl(rawUrl))
    if (Result.isFailure(normalized)) {
      const error = normalized.failure
      currentProcess().stderr.write(`${error instanceof Error ? error.message : String(error)}\n`)
      return 2
    }
    const url = normalized.success
    if (!existsSync(input)) { currentProcess().stderr.write(`${command}: ${input} does not exist\n`); return 2 }
    let expected: number | undefined
    if (args.includes("--expected-version")) {
      const raw = option(args, "--expected-version")
      if (raw === undefined || !/^\d+$/.test(raw) || !Number.isSafeInteger(Number(raw))) {
        currentProcess().stderr.write("--expected-version requires a non-negative integer\n")
        return 2
      }
      expected = Number(raw)
    }
    const email = option(args, "--email")
    const passwordEnv = option(args, "--password-env")
    const tokenEnv = option(args, "--token-env")
    if ((email || tokenEnv) && !credentialsAllowed(url)) { currentProcess().stderr.write("credentials are sent only over HTTPS (or HTTP to loopback)\n"); return 2 }
    const { pack, omitted } = loadPack(input, { orgId: org, environmentId: env })
    if (!pack.ok) { currentProcess().stdout.write(`${JSON.stringify(pack)}\n`); return 1 }
    // Printed before anything is sent, so a stop below still says what was left out.
    if (args.includes("--json")) for (const line of omittedLines(omitted)) currentProcess().stderr.write(`${line}\n`)
    let artifacts = pack.artifacts
    if (pendingSourceSchemas(artifacts)) {
      const checker = Option.getOrUndefined(yield* Effect.option(Effect.tryPromise(() => loadChecker())))
      if (!checker) { currentProcess().stderr.write("a mapping binds a source schema by reference; set NORN_CHECKER_WASM_PKG so the checker can pin its hash\n"); return 2 }
      artifacts = bindSourceSchemas(artifacts, checkPack(checker, artifacts, pack.baseArtifacts).receipt)
    }
    const headers: Record<string, string> = {}
    if (tokenEnv) {
      const token = environment(tokenEnv)[tokenEnv]
      if (!token) { currentProcess().stderr.write("token environment variable is unavailable\n"); return 2 }
      headers.authorization = `Bearer ${token}`
    } else if (email) {
      const password = passwordEnv ? environment(passwordEnv)[passwordEnv] : undefined
      if (!password) { currentProcess().stderr.write("--password-env names no set variable\n"); return 2 }
      const origin = new URL(url).origin
      // Studio accepts a state change only from its own origin.
      headers.cookie = yield* Effect.scoped(signIn(origin, email, password))
      headers.origin = origin
    }
    const { out, ok } = yield* Effect.promise(() => change({ url, org, env, headers }, command, artifacts, args.includes("--json"), expected, pack.retained, omitted))
    currentProcess().stdout.write(`${out.join("\n")}\n`)
    return ok ? 0 : 1
  }))
}
