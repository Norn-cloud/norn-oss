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
  readonly authenticate: (request: Request) => Promise<StudioSessionGrant | null>
  readonly resolveSession: (
    grant: StudioSessionGrant,
    sessionId: string,
  ) => Promise<VisualBuilderSession | null>
}

const DEFAULT_BASE_PATH = "/api/studio/builder"
const DEFAULT_MAX_BODY_BYTES = 2 * 1024 * 1024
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
    },
  })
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
    if (target === null || scenario === null || typeof scenario !== "object" || Array.isArray(scenario)) {
      return jsonResponse(400, {
        ok: false,
        code: "NORN-STUDIO-INVALID-SCENARIO",
        message: "scenario endpoint requires scenario object and optional target ('draft' | 'admitted')",
        currentRevision: session.getSnapshot().revision,
      })
    }
    const scenarioObj = scenario as Record<string, unknown>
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
      ...scenarioObj,
      org: grant.orgId,
      env: grant.envId,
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
      if (err instanceof NornLangError && err.diagnostics.some((d) => d.code === "NORN-BRIDGE-STALE-REVISION")) {
        return jsonResponse(409, {
          ok: false,
          sessionId,
          code: "NORN-BRIDGE-STALE-REVISION",
          message: err.diagnostics[0]!.message,
          currentRevision: session.getSnapshot().revision,
        })
      }
      return jsonResponse(400, {
        ok: false,
        sessionId,
        code: "NORN-STUDIO-SCENARIO-ERROR",
        message: err instanceof Error ? err.message : String(err),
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
