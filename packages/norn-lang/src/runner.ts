import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { basename, join } from "node:path"
import { emitTs, type EmittedTs } from "./emit_ts.ts"
import {
  definitionHashesFromJson,
  semanticSetHashFromJson,
} from "./hash.ts"
import { parseNorn } from "./parser.ts"
import type { NornFile } from "./ast.ts"
import { NornLangError, type Diagnostic, type Span } from "./span.ts"

export interface RunOptions {
  readonly file?: string
  readonly org?: string
  readonly env?: string
  readonly foundation?: boolean
  readonly nornBin?: string
  readonly timeoutMs?: number
  readonly maxOutputBytes?: number
}

const DEFAULT_SUBPROCESS_TIMEOUT_MS = 30_000
const MAX_SUBPROCESS_TIMEOUT_MS = 600_000
const DEFAULT_MAX_SUBPROCESS_OUTPUT_BYTES = 16 * 1024 * 1024
const DEFAULT_MAX_CONCURRENT_SUBPROCESSES = 4

let activeSubprocesses = 0
const subprocessWaitQueue: (() => void)[] = []

async function acquireSubprocessSlot(): Promise<void> {
  if (activeSubprocesses < DEFAULT_MAX_CONCURRENT_SUBPROCESSES) {
    activeSubprocesses += 1
    return
  }
  await new Promise<void>((resolve) => {
    subprocessWaitQueue.push(resolve)
  })
}

function releaseSubprocessSlot(): void {
  const next = subprocessWaitQueue.shift()
  if (next !== undefined) {
    next()
    return
  }
  activeSubprocesses = Math.max(0, activeSubprocesses - 1)
}

function resolveMaxOutputBytes(options: Pick<RunOptions, "maxOutputBytes"> = {}): number {
  return options.maxOutputBytes !== undefined && Number.isFinite(options.maxOutputBytes) && options.maxOutputBytes > 0
    ? Math.trunc(options.maxOutputBytes)
    : DEFAULT_MAX_SUBPROCESS_OUTPUT_BYTES
}

async function readBoundedFileText(path: string, maxBytes: number): Promise<string> {
  const file = Bun.file(path)
  if (file.size > maxBytes) {
    throw new NornLangError([
      {
        code: "NORN-LANG-OUTPUT-LIMIT",
        severity: "error",
        message: `norn output file exceeded ${maxBytes} bytes`,
        span: { file: "<norn>", start: 0, end: 0, line: 1, col: 1, endLine: 1, endCol: 1 },
      },
    ])
  }
  return await file.text()
}

interface SubprocessResult {
  readonly exitCode: number
  readonly stdout: string
  readonly stderr: string
}

async function readBoundedStream(
  stream: ReadableStream<Uint8Array> | null,
  maxBytes: number,
  signal: AbortSignal,
  onOverflow: () => void,
): Promise<{ readonly text: string; readonly overflowed: boolean }> {
  if (stream === null) return { text: "", overflowed: false }
  const reader = stream.getReader()
  const onAbort = (): void => {
    void reader.cancel().catch(() => {})
  }
  signal.addEventListener("abort", onAbort, { once: true })
  const chunks: Uint8Array[] = []
  let total = 0
  try {
    while (true) {
      const { done, value } = await reader.read()
      if (done) break
      if (value === undefined) continue
      total += value.byteLength
      if (total > maxBytes) {
        onOverflow()
        try {
          await reader.cancel()
        } catch {
        }
        return { text: "", overflowed: true }
      }
      chunks.push(value)
    }
  } catch {
    if (signal.aborted) return { text: "", overflowed: false }
    throw new Error("failed to read subprocess stream")
  } finally {
    signal.removeEventListener("abort", onAbort)
    reader.releaseLock()
  }
  const merged = new Uint8Array(total)
  let offset = 0
  for (const chunk of chunks) {
    merged.set(chunk, offset)
    offset += chunk.byteLength
  }
  return { text: Buffer.from(merged).toString("utf8"), overflowed: false }
}

export async function runBoundedProcess(
  proc: {
    readonly stdout: ReadableStream<Uint8Array> | null
    readonly stderr: ReadableStream<Uint8Array> | null
    readonly exited: Promise<number>
    readonly kill: (signal?: number | NodeJS.Signals) => void
  },
  options: Pick<RunOptions, "timeoutMs" | "maxOutputBytes"> = {},
): Promise<SubprocessResult> {
  const rawTimeout =
    options.timeoutMs !== undefined && Number.isFinite(options.timeoutMs) && options.timeoutMs > 0
      ? Math.trunc(options.timeoutMs)
      : DEFAULT_SUBPROCESS_TIMEOUT_MS
  const timeoutMs = Math.min(Math.max(1, rawTimeout), MAX_SUBPROCESS_TIMEOUT_MS)
  const maxBytes = resolveMaxOutputBytes(options)

  let timedOut = false
  let outputOverflowed = false
  const ac = new AbortController()
  const killSafe = (): void => {
    try {
      proc.kill("SIGKILL")
    } catch {
    }
  }

  const timer = setTimeout(() => {
    timedOut = true
    killSafe()
    ac.abort()
  }, timeoutMs)

  try {
    const [stdoutRes, stderrRes, exitCode] = await Promise.all([
      readBoundedStream(proc.stdout, maxBytes, ac.signal, () => {
        outputOverflowed = true
        killSafe()
        ac.abort()
      }),
      readBoundedStream(proc.stderr, maxBytes, ac.signal, () => {
        outputOverflowed = true
        killSafe()
        ac.abort()
      }),
      proc.exited,
    ])

    if (timedOut) {
      throw new NornLangError([
        {
          code: "NORN-LANG-TIMEOUT",
          severity: "error",
          message: `norn subprocess timed out after ${timeoutMs}ms`,
          span: { file: "<norn>", start: 0, end: 0, line: 1, col: 1, endLine: 1, endCol: 1 },
        },
      ])
    }
    if (outputOverflowed || stdoutRes.overflowed || stderrRes.overflowed) {
      throw new NornLangError([
        {
          code: "NORN-LANG-OUTPUT-LIMIT",
          severity: "error",
          message: `norn subprocess output exceeded ${maxBytes} bytes`,
          span: { file: "<norn>", start: 0, end: 0, line: 1, col: 1, endLine: 1, endCol: 1 },
        },
      ])
    }

    return { exitCode, stdout: stdoutRes.text, stderr: stderrRes.text }
  } catch (err) {
    killSafe()
    ac.abort()
    await proc.exited.catch(() => {})
    throw err
  } finally {
    clearTimeout(timer)
  }
}

async function runNornSubprocess(
  bin: string,
  args: readonly string[],
  options: Pick<RunOptions, "timeoutMs" | "maxOutputBytes"> = {},
): Promise<SubprocessResult> {
  await acquireSubprocessSlot()
  try {
    const proc = Bun.spawn([bin, ...args], {
      stdin: "ignore",
      stdout: "pipe",
      stderr: "pipe",
    })
    return await runBoundedProcess(proc, options)
  } finally {
    releaseSubprocessSlot()
  }
}

export interface CompileResult {
  readonly artifacts: readonly Record<string, unknown>[]
  readonly rawArtifactsJson: string
  readonly semanticHash: string
  readonly definitionHashes: ReadonlyMap<string, string>
  readonly clientCode?: string
}

export interface CheckResult {
  readonly admitted: boolean
  readonly receiptSha256?: string
  readonly diagnostics: readonly Diagnostic[]
  readonly rawReport: Record<string, unknown>
}

export interface ScenarioTestResult {
  readonly ok: boolean
  readonly passed: number
  readonly failed: number
  readonly rawReport: Record<string, unknown>
}

interface RawCheckerDiag {
  readonly code?: string
  readonly severity?: string
  readonly message?: string
  readonly artifactId?: string
  readonly span?: { readonly pointer?: string; readonly line?: number; readonly column?: number }
}

const CHECKER_REWRITES: readonly (readonly [RegExp, string])[] = [
  [/\bNorn\.declassify\b/g, "declassify"],
  [/\bNorn\.endorse\b/g, "endorse"],
  [/\bNorn\.match\b/g, "match"],
]

const TS_LEAK_PATTERNS = [
  /\bNorn\.\w+/,
  /@norn\/authoring/,
  /\bexport const /,
  /TypeScript/i,
]

function resolveNornBin(override?: string): string {
  const candidate = override ?? process.env["NORN_BIN"]
  if (candidate !== undefined && candidate.trim().length > 0) {
    return candidate
  }
  const onPath = Bun.which("norn")
  if (onPath !== null) {
    return onPath
  }
  throw new Error("norn binary not found on PATH; install 'norn' or set NORN_BIN")
}

function sanitizeCheckerMessage(message: string): string {
  let out = message
  for (const [pattern, replacement] of CHECKER_REWRITES) {
    out = out.replace(pattern, replacement)
  }
  return out
}

function mapCheckerDiagnostic(
  raw: RawCheckerDiag,
  emitted: EmittedTs,
  fallback: Span,
): { readonly diagnostic: Diagnostic; readonly internalError: boolean } {
  const code = typeof raw.code === "string" ? raw.code : "NORN-CHECK-ERROR"
  const severity = raw.severity === "warning" ? "warning" : "error"
  const artifactId = typeof raw.artifactId === "string" ? raw.artifactId : undefined
  const pointer = typeof raw.span?.pointer === "string" ? raw.span.pointer : undefined

  let span: Span | undefined
  if (artifactId !== undefined && pointer !== undefined) {
    span = emitted.pointerSpans.get(`${artifactId}#${pointer}`)
  }
  if (span === undefined && artifactId !== undefined) {
    span = emitted.pointerSpans.get(artifactId)
  }
  if (span === undefined && typeof raw.span?.line === "number") {
    span = emitted.lineSpans.get(raw.span.line)
  }

  const message = sanitizeCheckerMessage(typeof raw.message === "string" ? raw.message : "checker diagnostic")
  if (TS_LEAK_PATTERNS.some((re) => re.test(message))) {
    return {
      internalError: true,
      diagnostic: {
        code: "NORN-LANG-INTERNAL-UNMAPPED",
        severity: "error",
        message: `internal backend diagnostic failed syntax-isolation check (${code})`,
        span: span ?? fallback,
        ...(artifactId !== undefined ? { artifactId } : {}),
        ...(pointer !== undefined ? { pointer } : {}),
      },
    }
  }

  if (span === undefined) {
    return {
      internalError: true,
      diagnostic: {
        code: "NORN-LANG-INTERNAL-UNMAPPED",
        severity: "error",
        message: `unmapped backend diagnostic (${code}): ${message}`,
        span: fallback,
        ...(artifactId !== undefined ? { artifactId } : {}),
        ...(pointer !== undefined ? { pointer } : {}),
      },
    }
  }

  return {
    internalError: false,
    diagnostic: {
      code,
      severity,
      message,
      span,
      ...(artifactId !== undefined ? { artifactId } : {}),
      ...(pointer !== undefined ? { pointer } : {}),
    },
  }
}

function parseCompilerFailure(stderr: string, emitted: EmittedTs, fallback: Span): Diagnostic[] {
  const trimmed = stderr.trim()
  if (trimmed.startsWith("{")) {
    try {
      const parsed = JSON.parse(trimmed) as {
        readonly failures?: readonly {
          readonly diagnostics?: readonly {
            readonly code?: string
            readonly message?: string
            readonly start?: { readonly line?: number }
          }[]
        }[]
      }
      const out: Diagnostic[] = []
      for (const f of parsed.failures ?? []) {
        for (const d of f.diagnostics ?? []) {
          const code = typeof d.code === "string" ? d.code : "NORN-LANG-INTERNAL-UNMAPPED"
          const tsLine = typeof d.start?.line === "number" ? d.start.line : undefined
          const mapped = tsLine !== undefined ? emitted.lineSpans.get(tsLine) : undefined
          const msg = sanitizeCheckerMessage(typeof d.message === "string" ? d.message : "compiler diagnostic")
          if (TS_LEAK_PATTERNS.some((re) => re.test(msg))) {
            out.push({
              code: "NORN-LANG-INTERNAL-UNMAPPED",
              severity: "error",
              message: `internal backend compiler diagnostic failed syntax-isolation check (${code})`,
              span: mapped ?? fallback,
            })
          } else if (mapped === undefined) {
            out.push({
              code: "NORN-LANG-INTERNAL-UNMAPPED",
              severity: "error",
              message: `unmapped compiler diagnostic (${code})`,
              span: fallback,
            })
          } else {
            out.push({ code, severity: "error", message: msg, span: mapped })
          }
        }
      }
      if (out.length > 0) return out
    } catch {
      void 0
    }
  }
  const out: Diagnostic[] = []
  const lines = stderr.split(/\r?\n/).filter((l) => l.trim().length > 0)
  for (const line of lines) {
    const lineMatch = line.match(/:(\d+):(\d+)/)
    const tsLine = lineMatch !== null ? Number.parseInt(lineMatch[1]!, 10) : undefined
    const mapped = tsLine !== undefined ? emitted.lineSpans.get(tsLine) : undefined
    const codeMatch = line.match(/\[(NORN-[A-Z0-9-]+)\]/)
    const code = codeMatch !== null ? codeMatch[1]! : "NORN-LANG-INTERNAL-UNMAPPED"
    if (mapped === undefined || TS_LEAK_PATTERNS.some((re) => re.test(line))) {
      out.push({
        code: "NORN-LANG-INTERNAL-UNMAPPED",
        severity: "error",
        message: `unmapped backend compiler failure (${code})`,
        span: mapped ?? fallback,
      })
    } else {
      out.push({
        code,
        severity: "error",
        message: sanitizeCheckerMessage(line),
        span: mapped,
      })
    }
  }
  if (out.length === 0) {
    out.push({
      code: "NORN-LANG-INTERNAL-UNMAPPED",
      severity: "error",
      message: "norn compile failed without diagnostic output",
      span: fallback,
    })
  }
  return out
}

function verifyCompiledLifecycles(
  ast: NornFile,
  artifacts: readonly Record<string, unknown>[],
): Diagnostic[] {
  const diagnostics: Diagnostic[] = []
  const ns = ast.domain.namespace
  const byId = new Map<string, Record<string, unknown>>()
  for (const env of artifacts) {
    if (typeof env["artifactId"] === "string") {
      byId.set(env["artifactId"], env)
    }
  }

  for (const decl of ast.declarations) {
    if (decl.kind !== "object" || decl.lifecycle === undefined) continue
    const artifactId = `${ns}.${decl.name}.entity`
    const env = byId.get(artifactId)
    const payload = env?.["payload"] as Record<string, unknown> | undefined
    const objectType = payload?.["objectType"] as Record<string, unknown> | undefined
    const lifecycles = Array.isArray(objectType?.["lifecycles"]) ? objectType["lifecycles"] : []
    const lc = lifecycles[0] as Record<string, unknown> | undefined
    const rawTransitions = Array.isArray(lc?.["transitions"]) ? lc["transitions"] : []

    const compiledEdges = new Set<string>()
    for (const tr of rawTransitions) {
      if (tr === null || typeof tr !== "object") continue
      const t = tr as Record<string, unknown>
      const by = typeof t["id"] === "string" ? t["id"] : ""
      const to = typeof t["to"] === "string" ? t["to"] : ""
      const froms = Array.isArray(t["from"]) ? t["from"] : []
      for (const f of froms) {
        compiledEdges.add(`${String(f)} -> ${to} by ${by}`)
      }
    }

    const declaredEdges = new Set<string>()
    for (const tr of decl.lifecycle.transitions) {
      const key = `${tr.from} -> ${tr.to} by ${tr.by}`
      declaredEdges.add(key)
      if (!compiledEdges.has(key)) {
        diagnostics.push({
          code: "NORN-LANG-LIFECYCLE-MISMATCH",
          severity: "error",
          message: `declared lifecycle transition '${key}' on '${decl.name}' is not reachable in the compiled actions`,
          span: tr.span,
        })
      }
    }

    for (const edge of compiledEdges) {
      if (!declaredEdges.has(edge)) {
        diagnostics.push({
          code: "NORN-LANG-LIFECYCLE-MISMATCH",
          severity: "error",
          message: `compiled actions allow undeclared lifecycle transition '${edge}' on '${decl.name}'`,
          span: decl.lifecycle.span,
        })
      }
    }
  }
  return diagnostics
}

export async function compileNorn(
  source: string,
  options: RunOptions & { readonly withClient?: boolean } = {},
): Promise<CompileResult> {
  const file = options.file ?? "<input>.norn"
  const ast = parseNorn(source, file)
  const emitted = emitTs(ast)
  const bin = resolveNornBin(options.nornBin)
  const dir = mkdtempSync(join(tmpdir(), "norn-lang-"))
  try {
    const stem = basename(file).replace(/\.norn$/, "") || "module"
    const tsPath = join(dir, `${stem}.ts`)
    const outPath = join(dir, "artifacts.json")
    const clientPath = join(dir, "client.ts")
    writeFileSync(tsPath, emitted.code, "utf8")

    const args = ["compile", "--org", options.org ?? "org1", "--env", options.env ?? "dev", "--out", outPath]
    if (options.withClient === true) {
      args.push("--client-out", clientPath)
    }
    args.push(tsPath)

    const proc = await runNornSubprocess(bin, args, options)
    if (proc.exitCode !== 0) {
      throw new NornLangError(parseCompilerFailure(proc.stderr || proc.stdout, emitted, ast.span))
    }

    const maxBytes = resolveMaxOutputBytes(options)
    const rawArtifactsJson = await readBoundedFileText(outPath, maxBytes)
    const artifacts = JSON.parse(rawArtifactsJson) as Record<string, unknown>[]
    const lifecycleErrors = verifyCompiledLifecycles(ast, artifacts)
    if (lifecycleErrors.length > 0) {
      throw new NornLangError(lifecycleErrors)
    }
    const result: CompileResult = {
      artifacts,
      rawArtifactsJson,
      semanticHash: semanticSetHashFromJson(rawArtifactsJson),
      definitionHashes: definitionHashesFromJson(rawArtifactsJson),
    }
    if (options.withClient === true) {
      const clientCode = await readBoundedFileText(clientPath, maxBytes)
      return { ...result, clientCode }
    }
    return result
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}

export async function checkNorn(source: string, options: RunOptions = {}): Promise<CheckResult> {
  const file = options.file ?? "<input>.norn"
  const ast = parseNorn(source, file)
  const emitted = emitTs(ast)
  const bin = resolveNornBin(options.nornBin)
  const dir = mkdtempSync(join(tmpdir(), "norn-lang-"))
  try {
    const stem = basename(file).replace(/\.norn$/, "") || "module"
    const tsPath = join(dir, `${stem}.ts`)
    const artifactsPath = join(dir, "artifacts.json")
    writeFileSync(tsPath, emitted.code, "utf8")

    const compileProc = await runNornSubprocess(
      bin,
      ["compile", "--org", options.org ?? "org1", "--env", options.env ?? "dev", "--out", artifactsPath, tsPath],
      options,
    )
    if (compileProc.exitCode !== 0) {
      const compOut = compileProc.stderr.trim() || compileProc.stdout.trim()
      const diagnostics = parseCompilerFailure(compOut, emitted, ast.span)
      return {
        admitted: false,
        diagnostics,
        rawReport: { ok: false, stage: "compile" },
      }
    }
    const compiledArtifacts = JSON.parse(
      await readBoundedFileText(artifactsPath, resolveMaxOutputBytes(options)),
    ) as Record<string, unknown>[]
    const lifecycleErrors = verifyCompiledLifecycles(ast, compiledArtifacts)
    if (lifecycleErrors.length > 0) {
      return {
        admitted: false,
        diagnostics: lifecycleErrors,
        rawReport: { ok: false, stage: "lifecycle" },
      }
    }

    const args = [
      "check",
      "--source",
      tsPath,
      "--org",
      options.org ?? "org1",
      "--env",
      options.env ?? "dev",
      "--format",
      "json",
    ]
    if (options.foundation !== false) {
      args.push("--foundation")
    }

    const proc = await runNornSubprocess(bin, args, options)
    const stdout = proc.stdout.trim()
    const stderr = proc.stderr.trim()

    if (stdout.length === 0) {
      throw new NornLangError(parseCompilerFailure(stderr, emitted, ast.span))
    }

    let report: Record<string, unknown>
    try {
      report = JSON.parse(stdout) as Record<string, unknown>
    } catch {
      throw new NornLangError(parseCompilerFailure(stderr || stdout, emitted, ast.span))
    }

    if (Array.isArray(report["failures"]) && report["failures"].length > 0) {
      return {
        admitted: false,
        diagnostics: parseCompilerFailure(stdout, emitted, ast.span),
        rawReport: report,
      }
    }

    const diagContainer = report["diagnostics"]
    const rawDiags: RawCheckerDiag[] = Array.isArray(diagContainer)
      ? (diagContainer as RawCheckerDiag[])
      : diagContainer !== null &&
          typeof diagContainer === "object" &&
          Array.isArray((diagContainer as Record<string, unknown>)["diagnostics"])
        ? ((diagContainer as Record<string, unknown>)["diagnostics"] as RawCheckerDiag[])
        : []
    const mapped = rawDiags.map((d) => mapCheckerDiagnostic(d, emitted, ast.span))
    const diagnostics = mapped.map((m) => m.diagnostic)
    const hasInternalError = mapped.some((m) => m.internalError)
    const admitted = proc.exitCode === 0 && report["admitted"] === true && !hasInternalError
    if (!admitted && diagnostics.length === 0) {
      diagnostics.push({
        code: "NORN-LANG-INTERNAL-UNMAPPED",
        severity: "error",
        message: "checker refused module without structured diagnostics",
        span: ast.span,
      })
    }
    const receiptObj = report["receipt"]
    const receiptSha256 =
      typeof report["receiptSha256"] === "string"
        ? report["receiptSha256"]
        : receiptObj !== null &&
            typeof receiptObj === "object" &&
            typeof (receiptObj as Record<string, unknown>)["receiptSha256"] === "string"
          ? ((receiptObj as Record<string, unknown>)["receiptSha256"] as string)
          : undefined

    return {
      admitted,
      ...(receiptSha256 !== undefined ? { receiptSha256 } : {}),
      diagnostics,
      rawReport: report,
    }
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}

function redactDirDeep(value: unknown, dir: string, replacement: string): unknown {
  if (typeof value === "string") {
    return value.replaceAll(dir, replacement)
  }
  if (Array.isArray(value)) {
    return value.map((item) => redactDirDeep(item, dir, replacement))
  }
  if (value !== null && typeof value === "object") {
    const out: Record<string, unknown> = {}
    for (const key of Object.keys(value as Record<string, unknown>)) {
      out[key] = redactDirDeep((value as Record<string, unknown>)[key], dir, replacement)
    }
    return out
  }
  return value
}

export async function testNorn(
  source: string,
  scenario: Record<string, unknown>,
  options: RunOptions = {},
): Promise<ScenarioTestResult> {
  const org = typeof scenario["org"] === "string" ? scenario["org"] : (options.org ?? "org_demo")
  const env = typeof scenario["env"] === "string" ? scenario["env"] : (options.env ?? "dev")
  const compiled = await compileNorn(source, { ...options, org, env })
  const bin = resolveNornBin(options.nornBin)
  const dir = mkdtempSync(join(tmpdir(), "norn-lang-test-"))
  try {
    const artifactsPath = join(dir, "artifacts.json")
    const scenarioPath = join(dir, "scenario.json")
    writeFileSync(artifactsPath, JSON.stringify(compiled.artifacts, null, 2), "utf8")

    const { pack: _ignoredPack, ...scenarioWithoutPack } = scenario
    writeFileSync(scenarioPath, JSON.stringify(scenarioWithoutPack, null, 2), "utf8")

    const args = ["test", "--artifacts", artifactsPath, "--org", org, "--env", env, "--json", "--no-cache"]
    if (options.foundation !== false) {
      args.push("--foundation")
    }
    args.push(scenarioPath)

    const proc = await runNornSubprocess(bin, args, options)
    const stdout = proc.stdout.trim()
    const stderr = proc.stderr.trim().replaceAll(dir, "<scenario-dir>")
    if (stdout.length === 0) {
      throw new Error(`norn test produced no output (exit ${proc.exitCode}): ${stderr}`)
    }
    const rawParsed = JSON.parse(stdout) as Record<string, unknown>
    const report = redactDirDeep(rawParsed, dir, "<scenario-dir>") as Record<string, unknown>
    const scenarios = report["scenarios"]
    if (!Array.isArray(scenarios) || scenarios.length === 0) {
      return {
        ok: false,
        passed: 0,
        failed: 1,
        rawReport: report,
      }
    }
    let passed = 0
    let failed = 0
    for (const s of scenarios) {
      if (s !== null && typeof s === "object" && (s as Record<string, unknown>)["passed"] === true) {
        passed++
      } else {
        failed++
      }
    }
    return {
      ok: proc.exitCode === 0 && report["ok"] === true && passed > 0 && failed === 0,
      passed,
      failed,
      rawReport: report,
    }
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}

export async function compileTsFile(
  tsPath: string,
  options: RunOptions & { readonly withClient?: boolean } = {},
): Promise<CompileResult> {
  const bin = resolveNornBin(options.nornBin)
  const dir = mkdtempSync(join(tmpdir(), "norn-lang-ts-"))
  try {
    const outPath = join(dir, "artifacts.json")
    const clientPath = join(dir, "client.ts")
    const args = ["compile", "--org", options.org ?? "org1", "--env", options.env ?? "dev", "--out", outPath]
    if (options.withClient === true) {
      args.push("--client-out", clientPath)
    }
    args.push(tsPath)
    const proc = await runNornSubprocess(bin, args, options)
    if (proc.exitCode !== 0) {
      const detail = proc.stderr.trim() || proc.stdout.trim()
      throw new Error(`norn compile failed: ${detail}`)
    }
    const maxBytes = resolveMaxOutputBytes(options)
    const rawArtifactsJson = await readBoundedFileText(outPath, maxBytes)
    const artifacts = JSON.parse(rawArtifactsJson) as Record<string, unknown>[]
    const result: CompileResult = {
      artifacts,
      rawArtifactsJson,
      semanticHash: semanticSetHashFromJson(rawArtifactsJson),
      definitionHashes: definitionHashesFromJson(rawArtifactsJson),
    }
    if (options.withClient === true) {
      return { ...result, clientCode: await readBoundedFileText(clientPath, maxBytes) }
    }
    return result
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}
