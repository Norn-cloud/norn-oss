import { Data, Effect, Result, Schema } from "effect"
import { runtimeEnvironment } from "./environment.ts"
/**
 * The Rust checker, through its WASM ABI (`crates/norn-checker-wasm`,
 * `norn-checker-abi/2`).
 *
 * The authoring toolchain never re-implements a check: it hands canonical
 * JSON to the same checker `cargo test` runs and reports its findings
 * verbatim. The npm package is built by
 * `crates/norn-checker-wasm/scripts/build-pkg.ts` (CI job
 * `norn-ts-authoring`) and located through `NORN_CHECKER_WASM_PKG`; it is not
 * a dependency in `package.json`.
 */
import { existsSync, readFileSync, statSync } from "./file-system.ts"
import { join } from "node:path"
import { pathToFileURL } from "node:url"
import { TOOL_ROOT } from "./profile.ts"
import { cachedCheckerWasmDir } from "./runtime-cache.ts"

export interface WitnessMove {
  readonly side: string
  readonly label: string
}

export interface WitnessStep {
  readonly edge: number
  readonly moves: ReadonlyArray<WitnessMove>
}

export interface DiagnosticWitness {
  readonly steps?: ReadonlyArray<WitnessStep>
  readonly [key: string]: unknown
}

export type RippleStatus = "exact" | "unknown"

export type RippleImpactKind =
  | "direct_change"
  | "specialization_affected"
  | "writer_affected"
  | "law_affected"
  | "lifecycle_affected"
  | "policy_affected"
  | "projection_or_ui_affected"
  | "removed_dependency_broken"

export interface RippleEntry {
  readonly artifactId: string
  readonly kind: string
  readonly triggeredBy: ReadonlyArray<string>
  readonly via: ReadonlyArray<string>
  readonly impactKind: RippleImpactKind
}

export interface RippleBudgetExceeded {
  readonly resource: string
  readonly limit: number
  readonly detail: string
}

export interface RippleReport {
  readonly format: "norn-checker/ripple@1"
  readonly status: RippleStatus
  readonly roots: ReadonlyArray<string>
  readonly ripples: ReadonlyArray<RippleEntry>
  readonly budgetExceeded?: RippleBudgetExceeded
  readonly reason?: string
}

export interface CheckerDiagnostic {
  readonly code: string
  readonly severity: string
  readonly message: string
  readonly artifactId?: string
  readonly span?: unknown
  readonly witness?: DiagnosticWitness | null
  readonly source?: import("./builder/diagnostics.ts").SourceLocation
}

type PackRelease = Readonly<{ artifactId: string; version: string }>
type PinnedRelease = PackRelease & Readonly<{ sha256: string }>
type PackInstanceRef = Readonly<{ instanceId: string; pack: PinnedRelease }>
type EffectContract = Readonly<Record<
  "capability" | "subjectType" | "unit" | "effectiveDate" | "authority" | "retryKey" | "compensation", string
>>

/** Advisory review data from the checker. A provider selection requires a new admission. */
export interface BindingObligation {
  readonly scope: Readonly<Partial<Record<"orgId" | "tenantId" | "workspaceId" | "environmentId" | "businessUnitId", string>>>
  readonly consumer: PackInstanceRef
  readonly source: "instance" | { readonly import: string }
    | { readonly unresolved_dependency: PackRelease } | { readonly dependency: PinnedRelease }
  readonly required: EffectContract | null
  readonly selected: PackInstanceRef | null
  readonly reason: "missing_provider" | "missing_requirement" | "review_required" | "ambiguous_provider"
    | "incompatible_selection" | "cyclic_selection" | "stale_pin"
  readonly conflictingFields?: ReadonlyArray<keyof EffectContract>
  readonly proposals: ReadonlyArray<{ readonly provider: PackInstanceRef; readonly effect: EffectContract }>
  /** Total candidates before the checker limits the returned list. */
  readonly proposalCount: number
}

export interface CheckResult {
  readonly format: string
  readonly admitted: boolean
  readonly diagnostics: { readonly diagnostics: ReadonlyArray<CheckerDiagnostic> }
  readonly receipt: unknown
  readonly receiptSha256: string | null
  readonly bindingObligations?: ReadonlyArray<BindingObligation>
}

/** `norn/diagnostic@2`: the checker's diagnostic with its registry tier and guidance. */
export interface DiagnosticV2 {
  readonly code: string
  readonly tier: string | null
  readonly severity: string
  readonly message: string
  readonly span: unknown
  readonly artifactId: string | null
  readonly remediation: unknown
  readonly format: "norn/diagnostic@2"
  /** The registry tier that produced the finding; the same value as `tier`. */
  readonly phase: string | null
  /** Whether repeating the same request can succeed. A definition finding never is. */
  readonly retryable: boolean
  /** Exactly one of `fix` and `no_fix` is a string. */
  readonly fix: string | null
  readonly no_fix: string | null
  readonly witness?: DiagnosticWitness | null
}

export interface ExplainResult {
  readonly format: "norn/explain@2"
  readonly admitted: boolean
  readonly report: unknown
  readonly diagnostics: ReadonlyArray<DiagnosticV2>
}

export type LawVerdict =
  | { readonly ok: true; readonly verdict: "not_applicable" | "holds" | "violated" }
  | { readonly ok: true; readonly verdict: "excepted"; readonly applied: ReadonlyArray<string> }
  | { readonly ok: false; readonly code: string; readonly error: string }

export interface CheckerAbi {
  readonly evaluateLaw?: (law: unknown, subject: unknown) => LawVerdict
  /** `checkArtifactSet(artifacts, context)`; the context defaults to an empty base layer. */
  readonly checkArtifactSet: (artifacts: ReadonlyArray<unknown>, context?: unknown) => CheckResult
  readonly explainArtifactSet?: (artifacts: ReadonlyArray<unknown>, context: unknown, kind: string, id: string, options: unknown) => ExplainResult
  /** `rippleEffects(before, after, changedIds)`, absent from a package built before it existed. */
  readonly rippleEffects?: (before: ReadonlyArray<unknown>, after: ReadonlyArray<unknown>, changedIds: ReadonlyArray<string>) => RippleReport
  readonly version: () => Readonly<Record<string, string>>
}

interface WasmModule {
  readonly initSync: (options: { module: Uint8Array }) => unknown
  readonly checkArtifactSet: (artifactsJson: string, contextJson: string) => string
  readonly evaluateLaw?: (lawJson: string, subjectJson: string) => string
  readonly explainArtifactSet?: (artifactsJson: string, contextJson: string, kind: string, id: string, optionsJson: string) => string
  readonly rippleEffects?: (beforeJson: string, afterJson: string, changedIdsJson: string) => string
  readonly version: () => string
}

export const CHECKER_PKG_ENV = "NORN_CHECKER_WASM_PKG"

/** Where a released package carries its checker: built with it, next to `src`. */
export const BUNDLED_CHECKER = join(TOOL_ROOT, "checker")

function isRegularFile(path: string): boolean {
  return Result.getOrElse(Result.try(() => statSync(path).isFile()), () => false)
}

function hasCheckerPackage(dir: string): boolean {
  return isRegularFile(join(dir, "norn_checker_wasm.js")) && isRegularFile(join(dir, "norn_checker_wasm_bg.wasm"))
}

/**
 * The checker package directory, in strict priority order:
 * 1. `$NORN_CHECKER_WASM_PKG` override — wins whenever set, even when it names
 *    a directory without a package (that is an error to report, not a reason
 *    to use another checker silently);
 * 2. the package's bundled checker (`<package>/checker`), so a released CLI's
 *    matching checker is never silently replaced by a global cache;
 * 3. the cached prebuilt runtime (`~/.cache/norn/runtime/.../checker-wasm` or
 *    `$XDG_CACHE_HOME/norn/runtime/.../checker-wasm`, installed by `norn setup`).
 * Otherwise none.
 */
export function checkerPackageDir(env: Readonly<Record<string, string | undefined>> = runtimeEnvironment(), bundled: string = BUNDLED_CHECKER): string | undefined {
  const override = env[CHECKER_PKG_ENV]
  if (override) return override
  if (hasCheckerPackage(bundled)) return bundled
  const cached = cachedCheckerWasmDir(env)
  if (cached && hasCheckerPackage(cached)) return cached
  return undefined
}

/**
 * WASM freshness: in a source checkout (this tool beside `crates/norn-checker-wasm`),
 * a checker found only in the local runtime cache was built from some release
 * or earlier checkout, not from this source, so it can refuse definitions this
 * source admits (an IR field or write mode it predates) and report false
 * failures. Returns why that checker is not trusted here, or `undefined` when
 * the checker is an explicit override, the bundled one, or outside a checkout.
 */
export function staleCheckerWarning(
  env: Readonly<Record<string, string | undefined>> = runtimeEnvironment(),
  bundled: string = BUNDLED_CHECKER,
  sourceCrate: string = join(TOOL_ROOT, "..", "..", "crates", "norn-checker-wasm", "Cargo.toml"),
): string | undefined {
  const dir = checkerPackageDir(env, bundled)
  if (dir === undefined || env[CHECKER_PKG_ENV] || dir === bundled || !isRegularFile(sourceCrate)) return undefined
  return `norn: the cached checker at ${dir} was not built from this source checkout and may predate it; build crates/norn-checker-wasm (wasm-pack build --target web) and set ${CHECKER_PKG_ENV} to its package`
}

/** Load the checker package from `dir` (default: `checkerPackageDir()`); undefined when there is none. */
export function loadChecker(dir: string | undefined = checkerPackageDir()): Promise<CheckerAbi | undefined> {
  return Effect.runPromise(Effect.gen(function* () {
    if (!dir) return undefined
    const js = join(dir, "norn_checker_wasm.js")
    const wasm = join(dir, "norn_checker_wasm_bg.wasm")
    if (!existsSync(js) || !existsSync(wasm)) return yield* new CheckerError({ message: `${CHECKER_PKG_ENV}=${dir} holds no norn-checker-wasm package` })
    // oxlint-disable-next-line no-unsanitized/method -- Local file URL verified with existsSync above.
    const abi = yield* Effect.promise(() => import(pathToFileURL(js).href) as Promise<WasmModule>)
    abi.initSync({ module: readFileSync(wasm) })
    const version: unknown = typeof abi.version === "function" ? JSON.parse(abi.version()) : undefined
    if (!isChecker(version)) return yield* new CheckerError({ message: "Incompatible checker package, expected norn-checker-abi/2" })
    return bindChecker(abi, version)
  }))
}

class CheckerError extends Data.TaggedError("CheckerError")<{ message: string }> {}
const isChecker = Schema.is(Schema.Struct({ abi: Schema.Literal("norn-checker-abi/2") }))

function bindChecker(abi: WasmModule, version: object): CheckerAbi {
  const explain = abi.explainArtifactSet?.bind(abi)
  const evaluateLaw = abi.evaluateLaw?.bind(abi)
  const rippleEffects = abi.rippleEffects?.bind(abi)
  return {
    ...(evaluateLaw ? {
      evaluateLaw: (law: unknown, subject: unknown) => JSON.parse(evaluateLaw(JSON.stringify(law), JSON.stringify(subject))) as LawVerdict,
    } : {}),
    checkArtifactSet: (artifacts, context = null) =>
      JSON.parse(abi.checkArtifactSet(JSON.stringify(artifacts), JSON.stringify(context))) as CheckResult,
    ...(explain ? {
      explainArtifactSet: (artifacts: ReadonlyArray<unknown>, context: unknown, kind: string, id: string, options: unknown) =>
        JSON.parse(explain(JSON.stringify(artifacts), JSON.stringify(context ?? {}), kind, id, JSON.stringify(options))) as ExplainResult,
    } : {}),
    ...(rippleEffects ? {
      rippleEffects: (before: ReadonlyArray<unknown>, after: ReadonlyArray<unknown>, changedIds: ReadonlyArray<string>) =>
        JSON.parse(rippleEffects(JSON.stringify(before), JSON.stringify(after), JSON.stringify(changedIds))) as RippleReport,
    } : {}),
    version: () => ({ ...version }) as Record<string, string>,
  }
}

/** Map a checker JSON pointer to its most specific compiler-owned TS location. */
export function sourceMappedDiagnostics<D extends { readonly span?: unknown; readonly artifactId?: string | null }>(
  diagnostics: ReadonlyArray<D>,
  sourceMap: ReadonlyArray<import("./native-compiler.ts").DefinitionSource>,
): ReadonlyArray<D & { readonly source?: import("./builder/diagnostics.ts").SourceLocation }> {
  const byArtifact = new Map<string, Array<import("./native-compiler.ts").DefinitionSource>>()
  for (const entry of sourceMap) {
    let bucket = byArtifact.get(entry.artifactId)
    if (!bucket) { bucket = []; byArtifact.set(entry.artifactId, bucket) }
    bucket.push(entry)
  }
  for (const bucket of byArtifact.values()) bucket.sort((a, b) => b.pointer.length - a.pointer.length)
  return diagnostics.map((d) => {
    if (!d.artifactId) return d
    const bucket = byArtifact.get(d.artifactId)
    if (!bucket) return d
    const pointer = typeof d.span === "object" && d.span !== null && "pointer" in d.span ? String(d.span.pointer) : ""
    const match = bucket.find((s) => pointer === s.pointer || pointer.startsWith(`${s.pointer}/`))
    return match ? { ...d, source: match.at } : d
  })
}
