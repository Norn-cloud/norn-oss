import { exportInventoryManifest } from "./inventory.ts"
import { NornLangError } from "./span.ts"
import type { BridgeCommand, VisualBuilderSession } from "./visual_bridge.ts"

export type BuilderGrant = "builder.read" | "builder.write" | "builder.verify" | "builder.scenario"

export interface StudioSessionGrant {
  readonly actorId: string
  readonly orgId: string
  readonly envId: string
  readonly grants: ReadonlySet<BuilderGrant> | readonly BuilderGrant[]
}

export interface StudioBuilderHandlerConfig {
  readonly basePath?: string
  readonly maxBodyBytes?: number
  readonly allowedOrigins?: readonly string[]
  readonly authenticate: (request: Request) => Promise<StudioSessionGrant | null>
  readonly resolveSession: (
    grant: StudioSessionGrant,
    sessionId: string,
  ) => Promise<VisualBuilderSession | null>
}

const DEFAULT_BASE_PATH = "/api/studio/builder"
const DEFAULT_MAX_BODY_BYTES = 2 * 1024 * 1024

const ALLOWED_SCENARIO_KEYS: ReadonlySet<string> = new Set([
  "name",
  "org",
  "env",
  "clockMs",
  "functionAuthorities",
  "steps",
])

const ALLOWED_SCENARIO_STEP_OPS: ReadonlySet<string> = new Set([
  "advance_clock",
  "observation",
  "assert_invariant",
  "assert_quarantine",
  "question",
  "fork",
  "defs",
  "action",
  "seed",
  "get_object",
  "reveal",
  "list_objects",
])

function hasForbiddenKeysRpc(value: unknown, depth = 0): boolean {
  if (depth > 32) return true
  if (value === null || typeof value !== "object") return false
  if (Array.isArray(value)) {
    return value.some((item) => hasForbiddenKeysRpc(item, depth + 1))
  }
  for (const key of Object.keys(value as Record<string, unknown>)) {
    if (key === "__proto__" || key === "constructor" || key === "prototype") return true
    if (hasForbiddenKeysRpc((value as Record<string, unknown>)[key], depth + 1)) return true
  }
  return false
}

function validateScenarioSteps(steps: unknown, depth = 0): string | null {
  if (depth > 4) return "scenario step nesting exceeds limit"
  if (!Array.isArray(steps)) return "scenario.steps must be an array"
  for (let i = 0; i < steps.length; i++) {
    const step = steps[i]
    if (step === null || typeof step !== "object" || Array.isArray(step)) {
      return `scenario.steps[${i}] must be a JSON object`
    }
    const rec = step as Record<string, unknown>
    const op = rec["op"]
    if (typeof op !== "string" || !ALLOWED_SCENARIO_STEP_OPS.has(op)) {
      return `scenario.steps[${i}] has disallowed or invalid op '${String(op)}'`
    }
    if ("source" in rec || "artifacts" in rec) {
      return `scenario.steps[${i}] must not reference host paths ('source'/'artifacts')`
    }
    if (op === "fork") {
      const nestedErr = validateScenarioSteps(rec["steps"], depth + 1)
      if (nestedErr !== null) return nestedErr
    }
  }
  return null
}

function validateRpcScenario(raw: unknown): { readonly ok: true; readonly value: Record<string, unknown> } | { readonly ok: false; readonly error: string } {
  if (raw === null || typeof raw !== "object" || Array.isArray(raw)) {
    return { ok: false, error: "scenario must be a JSON object" }
  }
  if (hasForbiddenKeysRpc(raw)) {
    return { ok: false, error: "scenario contains forbidden property name or exceeds nesting depth" }
  }
  const obj = raw as Record<string, unknown>
  for (const key of Object.keys(obj)) {
    if (!ALLOWED_SCENARIO_KEYS.has(key)) {
      return { ok: false, error: `scenario field '${key}' is not allowed over Studio RPC` }
    }
  }
  if (typeof obj["name"] !== "string" || obj["name"].trim().length === 0) {
    return { ok: false, error: "scenario.name must be a non-empty string" }
  }
  if (obj["org"] !== undefined && typeof obj["org"] !== "string") {
    return { ok: false, error: "scenario.org must be a string when present" }
  }
  if (obj["env"] !== undefined && typeof obj["env"] !== "string") {
    return { ok: false, error: "scenario.env must be a string when present" }
  }
  if (obj["clockMs"] !== undefined && (typeof obj["clockMs"] !== "number" || !Number.isInteger(obj["clockMs"]) || obj["clockMs"] < 0)) {
    return { ok: false, error: "scenario.clockMs must be a non-negative integer" }
  }
  if (
    obj["functionAuthorities"] !== undefined &&
    (!Array.isArray(obj["functionAuthorities"]) || !obj["functionAuthorities"].every((x) => typeof x === "string"))
  ) {
    return { ok: false, error: "scenario.functionAuthorities must be a string array" }
  }
  const stepsErr = validateScenarioSteps(obj["steps"])
  if (stepsErr !== null) {
    return { ok: false, error: stepsErr }
  }
  return { ok: true, value: obj }
}
const SESSION_ID_RE = /^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/

function hasGrant(grant: StudioSessionGrant, required: BuilderGrant): boolean {
  if (grant.grants instanceof Set) {
    return grant.grants.has(required)
  }
  return Array.isArray(grant.grants) && grant.grants.includes(required)
}

function jsonResponse(status: number, body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: {
      "content-type": "application/json; charset=utf-8",
      "cache-control": "no-store",
      "x-content-type-options": "nosniff",
    },
  })
}

function isJsonContentType(request: Request): boolean {
  const raw = request.headers.get("content-type")
  if (raw === null) return false
  const mediaType = raw.split(";", 1)[0]?.trim().toLowerCase()
  return mediaType === "application/json"
}

function validateOrigin(request: Request, url: URL, allowedOrigins: ReadonlySet<string> | null): Response | null {
  const origin = request.headers.get("origin")
  if (allowedOrigins !== null) {
    if (origin === null || !allowedOrigins.has(origin)) {
      return jsonResponse(403, {
        ok: false,
        code: "NORN-STUDIO-ORIGIN-FORBIDDEN",
        message: "request origin is not permitted",
      })
    }
    return null
  }
  if (origin !== null && origin !== url.origin) {
    return jsonResponse(403, {
      ok: false,
      code: "NORN-STUDIO-ORIGIN-FORBIDDEN",
      message: "cross-origin request rejected",
    })
  }
  return null
}

async function readBoundedBytes(
  request: Request,
  maxBytes: number,
): Promise<{ readonly ok: true; readonly bytes: Uint8Array } | { readonly ok: false; readonly response: Response }> {
  const contentLength = request.headers.get("content-length")
  if (contentLength !== null) {
    const declared = Number(contentLength)
    if (Number.isFinite(declared) && declared > maxBytes) {
      try {
        await request.body?.cancel()
      } catch {
      }
      return {
        ok: false,
        response: jsonResponse(413, {
          ok: false,
          code: "NORN-STUDIO-PAYLOAD-TOO-LARGE",
          message: `request body exceeds ${maxBytes} bytes`,
        }),
      }
    }
  }

  if (request.body === null) {
    return { ok: true, bytes: new Uint8Array(0) }
  }

  const reader = request.body.getReader()
  const chunks: Uint8Array[] = []
  let total = 0
  try {
    while (true) {
      const { done, value } = await reader.read()
      if (done) break
      if (value === undefined) continue
      total += value.byteLength
      if (total > maxBytes) {
        await reader.cancel()
        return {
          ok: false,
          response: jsonResponse(413, {
            ok: false,
            code: "NORN-STUDIO-PAYLOAD-TOO-LARGE",
            message: `request body exceeds ${maxBytes} bytes`,
          }),
        }
      }
      chunks.push(value)
    }
  } finally {
    reader.releaseLock()
  }

  const merged = new Uint8Array(total)
  let offset = 0
  for (const chunk of chunks) {
    merged.set(chunk, offset)
    offset += chunk.byteLength
  }
  return { ok: true, bytes: merged }
}

async function readBoundedJson(
  request: Request,
  maxBytes: number,
): Promise<{ readonly ok: true; readonly data: Record<string, unknown> } | { readonly ok: false; readonly response: Response }> {
  const read = await readBoundedBytes(request, maxBytes)
  if (!read.ok) return read

  let parsed: unknown
  try {
    parsed = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(read.bytes))
  } catch {
    return {
      ok: false,
      response: jsonResponse(400, {
        ok: false,
        code: "NORN-STUDIO-INVALID-JSON",
        message: "request body must be valid UTF-8 JSON",
      }),
    }
  }
  if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) {
    return {
      ok: false,
      response: jsonResponse(400, {
        ok: false,
        code: "NORN-STUDIO-INVALID-BODY",
        message: "request body must be a JSON object",
      }),
    }
  }
  return { ok: true, data: parsed as Record<string, unknown> }
}

function parseOptionalExpectedRevision(
  body: Record<string, unknown>,
): { readonly ok: true; readonly value: number | undefined } | { readonly ok: false; readonly response: Response } {
  const raw = body["expectedRevision"]
  if (raw === undefined) return { ok: true, value: undefined }
  if (typeof raw !== "number" || !Number.isSafeInteger(raw) || raw < 1) {
    return {
      ok: false,
      response: jsonResponse(400, {
        ok: false,
        code: "NORN-STUDIO-INVALID-REVISION",
        message: "expectedRevision must be a positive safe integer",
      }),
    }
  }
  return { ok: true, value: raw }
}

export function createStudioBuilderHandler(config: StudioBuilderHandlerConfig): (request: Request) => Promise<Response> {
  const basePath = (config.basePath ?? DEFAULT_BASE_PATH).replace(/\/+$/, "")
  const maxBodyBytes = config.maxBodyBytes ?? DEFAULT_MAX_BODY_BYTES
  const allowedOrigins = config.allowedOrigins !== undefined ? new Set(config.allowedOrigins) : null

  const handleInner = async (request: Request): Promise<Response> => {
    const url = new URL(request.url)
    const pathname = url.pathname.replace(/\/+$/, "")
    if (pathname !== basePath && !pathname.startsWith(`${basePath}/`)) {
      return jsonResponse(404, { ok: false, code: "NORN-STUDIO-NOT-FOUND", message: "route not found" })
    }
    const rel = pathname.slice(basePath.length)

    const grant = await config.authenticate(request)
    if (grant === null) {
      return jsonResponse(401, {
        ok: false,
        code: "NORN-STUDIO-UNAUTHENTICATED",
        message: "authenticated Studio session required",
      })
    }

    if (request.method !== "GET" && request.method !== "HEAD") {
      const originFailure = validateOrigin(request, url, allowedOrigins)
      if (originFailure !== null) return originFailure
      if (request.method === "POST" && !isJsonContentType(request)) {
        return jsonResponse(415, {
          ok: false,
          code: "NORN-STUDIO-UNSUPPORTED-MEDIA-TYPE",
          message: "content-type must be application/json",
        })
      }
    }

    if (request.method === "GET" && rel === "/inventory") {
      if (!hasGrant(grant, "builder.read")) {
        return jsonResponse(403, {
          ok: false,
          code: "NORN-STUDIO-FORBIDDEN",
          message: "missing required grant 'builder.read'",
        })
      }
      return jsonResponse(200, {
        ok: true,
        inventory: exportInventoryManifest(),
      })
    }

    const match = /^\/sessions\/([^/]+)\/(snapshot|command|verify|scenario)$/.exec(rel)
    if (match === null) {
      return jsonResponse(404, { ok: false, code: "NORN-STUDIO-NOT-FOUND", message: "builder endpoint not found" })
    }

    let sessionId: string
    try {
      sessionId = decodeURIComponent(match[1]!)
    } catch {
      return jsonResponse(400, {
        ok: false,
        code: "NORN-STUDIO-INVALID-SESSION-ID",
        message: "malformed percent-encoding in session identifier",
      })
    }
    const action = match[2]!
    if (!SESSION_ID_RE.test(sessionId)) {
      return jsonResponse(400, {
        ok: false,
        code: "NORN-STUDIO-INVALID-SESSION-ID",
        message: "invalid session identifier",
      })
    }

    const requiredGrant: BuilderGrant =
      action === "snapshot"
        ? "builder.read"
        : action === "command"
          ? "builder.write"
          : action === "verify"
            ? "builder.verify"
            : "builder.scenario"

    const expectedMethod = action === "snapshot" ? "GET" : "POST"
    if (request.method !== expectedMethod) {
      return jsonResponse(405, {
        ok: false,
        code: "NORN-STUDIO-METHOD-NOT-ALLOWED",
        message: `expected ${expectedMethod} for ${action}`,
      })
    }

    if (!hasGrant(grant, requiredGrant)) {
      return jsonResponse(403, {
        ok: false,
        code: "NORN-STUDIO-FORBIDDEN",
        message: `missing required grant '${requiredGrant}'`,
      })
    }

    const session = await config.resolveSession(grant, sessionId)
    if (session === null) {
      return jsonResponse(404, {
        ok: false,
        code: "NORN-STUDIO-SESSION-NOT-FOUND",
        message: `builder session '${sessionId}' not found in scope ${grant.orgId}/${grant.envId}`,
      })
    }

    if (action === "snapshot") {
      const snap = session.getSnapshot()
      return jsonResponse(200, {
        ok: true,
        sessionId,
        ...snap,
      })
    }

    const parsedBody = await readBoundedJson(request, maxBodyBytes)
    if (!parsedBody.ok) return parsedBody.response
    const body = parsedBody.data

    if (action === "command") {
      const revCheck = parseOptionalExpectedRevision(body)
      if (!revCheck.ok) return revCheck.response
      const commandId = body["commandId"]
      const op = body["op"]
      if (
        revCheck.value === undefined ||
        typeof commandId !== "string" ||
        commandId.trim().length === 0 ||
        op === null ||
        typeof op !== "object" ||
        Array.isArray(op)
      ) {
        return jsonResponse(400, {
          ok: false,
          code: "NORN-STUDIO-INVALID-COMMAND",
          message: "command requires expectedRevision, non-empty commandId, and op object",
          currentRevision: session.getSnapshot().revision,
        })
      }
      const cmd: BridgeCommand = {
        expectedRevision: revCheck.value,
        commandId,
        op: op as BridgeCommand["op"],
      }
      const res = await session.applyCommand(cmd, { org: grant.orgId, env: grant.envId })
      if (!res.ok) {
        const status =
          res.code === "NORN-BRIDGE-STALE-REVISION" ||
          res.code === "NORN-BRIDGE-COMMAND-ID-REUSED" ||
          res.code === "NORN-BRIDGE-INVALID-RAW-SOURCE"
            ? 409
            : 400
        return jsonResponse(status, { sessionId, ...res })
      }
      return jsonResponse(200, { sessionId, ...res })
    }

    if (action === "verify") {
      const revCheck = parseOptionalExpectedRevision(body)
      if (!revCheck.ok) return revCheck.response
      const result = await session.verify({
        org: grant.orgId,
        env: grant.envId,
        ...(revCheck.value !== undefined ? { expectedRevision: revCheck.value } : {}),
      })
      return jsonResponse(result.stale ? 409 : 200, {
        ok: !result.stale,
        sessionId,
        ...(result.stale ? { code: "NORN-BRIDGE-STALE-REVISION" } : {}),
        ...result,
      })
    }

    const revCheck = parseOptionalExpectedRevision(body)
    if (!revCheck.ok) return revCheck.response
    const targetRaw = body["target"]
    const target = targetRaw === undefined ? "draft" : targetRaw === "draft" || targetRaw === "admitted" ? targetRaw : null
    const scenario = body["scenario"]
    if (target === null) {
      return jsonResponse(400, {
        ok: false,
        code: "NORN-STUDIO-INVALID-SCENARIO",
        message: "scenario endpoint requires target ('draft' | 'admitted')",
        currentRevision: session.getSnapshot().revision,
      })
    }
    const scenarioCheck = validateRpcScenario(scenario)
    if (!scenarioCheck.ok) {
      return jsonResponse(400, {
        ok: false,
        code: "NORN-STUDIO-INVALID-SCENARIO",
        message: scenarioCheck.error,
        currentRevision: session.getSnapshot().revision,
      })
    }
    const scenarioObj = scenarioCheck.value
    if (
      (scenarioObj["org"] !== undefined && scenarioObj["org"] !== grant.orgId) ||
      (scenarioObj["env"] !== undefined && scenarioObj["env"] !== grant.envId)
    ) {
      return jsonResponse(403, {
        ok: false,
        sessionId,
        code: "NORN-STUDIO-SCOPE-MISMATCH",
        message: `scenario scope must match granted scope ${grant.orgId}/${grant.envId}`,
        currentRevision: session.getSnapshot().revision,
      })
    }
    const scopedScenario: Record<string, unknown> = {
      name: scenarioObj["name"],
      org: grant.orgId,
      env: grant.envId,
      ...(scenarioObj["clockMs"] !== undefined ? { clockMs: scenarioObj["clockMs"] } : {}),
      ...(scenarioObj["functionAuthorities"] !== undefined ? { functionAuthorities: scenarioObj["functionAuthorities"] } : {}),
      steps: scenarioObj["steps"],
    }
    try {
      const result = await session.runScenario(scopedScenario, {
        org: grant.orgId,
        env: grant.envId,
        target,
        ...(revCheck.value !== undefined ? { expectedRevision: revCheck.value } : {}),
      })
      return jsonResponse(200, {
        sessionId,
        ...result,
      })
    } catch (err) {
      if (err instanceof NornLangError) {
        if (err.diagnostics.some((d) => d.code === "NORN-BRIDGE-STALE-REVISION")) {
          return jsonResponse(409, {
            ok: false,
            sessionId,
            code: "NORN-BRIDGE-STALE-REVISION",
            message: err.diagnostics[0]!.message,
            currentRevision: session.getSnapshot().revision,
          })
        }
        if (err.diagnostics.some((d) => d.code === "NORN-LANG-TIMEOUT")) {
          return jsonResponse(504, {
            ok: false,
            sessionId,
            code: "NORN-STUDIO-TIMEOUT",
            message: "scenario execution timed out",
            currentRevision: session.getSnapshot().revision,
          })
        }
        if (err.diagnostics.some((d) => d.code === "NORN-BRIDGE-SCENARIO-UNAVAILABLE")) {
          return jsonResponse(400, {
            ok: false,
            sessionId,
            code: "NORN-STUDIO-SCENARIO-ERROR",
            message: err.diagnostics[0]!.message,
            currentRevision: session.getSnapshot().revision,
          })
        }
      }
      return jsonResponse(400, {
        ok: false,
        sessionId,
        code: "NORN-STUDIO-SCENARIO-ERROR",
        message: "scenario execution failed",
        currentRevision: session.getSnapshot().revision,
      })
    }
  }

  return async (request: Request): Promise<Response> => {
    try {
      return await handleInner(request)
    } catch {
      return jsonResponse(500, {
        ok: false,
        code: "NORN-STUDIO-INTERNAL-ERROR",
        message: "internal builder error",
      })
    }
  }
}
