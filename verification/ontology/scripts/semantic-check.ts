#!/usr/bin/env bun
import { join, relative } from "node:path"
import {
  type AppError, Effect, ScriptError, existsSync, isRegularFile, readFileText,
  repoRootFromScript, runMain, sha256File, statSync, writeLine,
} from "../../../scripts/ci/lib/runtime.ts"

const ROOT = repoRootFromScript(import.meta.dir, 3)
const MAX_DERIVED_BYTES = 5 * 1024 * 1024
const SHA256_RE = /^[0-9a-f]{64}$/
const GIT_SHA_RE = /^[\da-f]{40}$/
const DATE_RE = /^(\d{4})-(\d{2})-(\d{2})$/
const UTC_INSTANT_RE = /^(\d{4})-(\d{2})-(\d{2})t(\d{2}):(\d{2}):(\d{2})(?:\.\d{1,9})?z$/i
const MONTH_DAYS = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31] as const
const ALLOWED_RELATIONS = new Set(["exact_match", "close_match", "broad_match", "narrow_match", "related_match"])
const QUDT_REPO = "https://github.com/qudt/qudt-public-repo"
const MAPPING_PROVENANCE_OBLIGATIONS = new Map([
  ["norn.ontology-pack.company-commerce", "ontology.mapping-provenance"],
  ["norn.ontology-pack.quantity-units", "quantity-ontology.mapping-provenance"],
])
const MAPPING_ARITHMETIC_IMPL_REFS = [
  "crates/norn-checker/src/ontology/mapping_core.rs",
  "crates/norn-checker/src/ontology/mapping.rs",
  "norn_checker::validate_ontology_pack",
] as const
const MAPPING_ARITHMETIC_EVIDENCE_REFS = [
  "crates/norn-checker/src/ontology/mapping_core.rs",
  "crates/norn-checker/src/ontology/mapping.rs",
] as const
const FULL_CLAIMS = new Set(["implemented_executable", "verified_mapping_arithmetic_and_runtime"])
const RESIDUAL_REQUIRED = new Set([
  "partial_executable", "open_gap", "sampled_external_semantics", "open_foundational_proof", "open_no_exact_mapping_claims_v0",
])
const ALLOWED_STATUSES = new Set([...FULL_CLAIMS, ...RESIDUAL_REQUIRED])
const ALLOWED_CLASSES = new Set([
  "checked_mapping_arithmetic", "runtime_enforcement", "bounded_static_check", "sampled_semantics", "open_gap",
])
const OPEN_OR_SAMPLED = new Set(["sampled_external_semantics", "open_gap"])
const REQUIRED_ARTIFACTS = ["canonical", "owl", "shacl", "projectionContract", "proofObligations"] as const
const BASE_FORBIDDEN = ["capability_grant", "authorization_decision", "transition_guard", "authoritative_state_mutation"] as const
const QUANTITY_FORBIDDEN = ["unit_conversion_execution", "quantity_conservation_decision"] as const
const QUANTITY_BOUNDARY = ["conversionRulesDefined", "conversionExecutionAllowed", "ucumContentVendored", "ucumMappingsDefined"] as const
const REQUIRED_COMMERCE: readonly (readonly [string, string])[] = [
  ["norn.commerce.product", "https://schema.org/Product"],
  ["norn.commerce.offer", "https://schema.org/Offer"],
  ["norn.commerce.order", "https://schema.org/Order"],
  ["norn.commerce.order-item", "https://schema.org/OrderItem"],
  ["norn.company.organization", "https://schema.org/Organization"],
  ["norn.company.person", "https://schema.org/Person"],
  ["norn.company.postal-address", "https://schema.org/PostalAddress"],
]
const SUFFIX_RULES: readonly (readonly [string, ReadonlySet<string>])[] = [
  [".projection-static-reproducibility", new Set(["open_gap"])],
  [".owl-semantic-equivalence", OPEN_OR_SAMPLED],
  [".shacl-differential-equivalence", OPEN_OR_SAMPLED],
  [".mapping-correctness-proof", new Set(["open_no_exact_mapping_claims_v0", "open_gap"])],
  [".registry-checker-proof", new Set(["open_foundational_proof", "open_gap"])],
]

const COMMON_OBLIGATIONS = [
  "closed-promotion", "semantic-only", "mapping-provenance", "projection-static-reproducibility",
  "owl-semantic-equivalence", "shacl-differential-equivalence", "registry-checker-proof",
]
const REQUIRED_OBLIGATIONS = new Map([
  ["norn.ontology-pack.company-commerce", [...COMMON_OBLIGATIONS, "registry-membership", "pinned-sources"].map(id => "ontology." + id)],
  ["norn.ontology-pack.quantity-units", [
    ...COMMON_OBLIGATIONS, "conservative-mapping", "qudt-pin", "ucum-reference-isolation",
    "no-conversion-authority", "term-reference-resolution", "mapping-correctness-proof",
  ].map(id => "quantity-ontology." + id)],
])

type JsonRecord = Record<string, unknown>
interface BundleReport {
  readonly packId: string
  readonly lifecycle: string
  readonly obligationCount: number
  readonly unreviewedMappings: number
  readonly unauthenticatedRemoteSources: readonly string[]
  readonly statusCounts: Readonly<Record<string, number>>
  readonly evidenceClassCounts: Readonly<Record<string, number>>
}

const isRec = (v: unknown): v is JsonRecord => typeof v === "object" && v !== null && !Array.isArray(v)
const rec = (v: unknown): JsonRecord => (isRec(v) ? v : {})
const str = (v: unknown): string => (typeof v === "string" ? v : "")
const isRemote = (p: string): boolean => p.startsWith("http://") || p.startsWith("https://")
const isReviewer = (v: string): boolean => /^(?:principal\.|user:)[A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]+)*$/.test(v)

function isCalendarDate(year: number, month: number, day: number): boolean {
  if (year < 1 || month < 1 || month > 12 || day < 1) return false
  const leap = (year % 4 === 0 && year % 100 !== 0) || year % 400 === 0
  const maxDay = month === 2 && leap ? 29 : (MONTH_DAYS[month - 1] ?? 0)
  return day <= maxDay
}

function isDate(v: string): boolean {
  const m = DATE_RE.exec(v)
  return m !== null && isCalendarDate(Number(m[1]), Number(m[2]), Number(m[3]))
}

function isUtcInstant(v: string): boolean {
  if (!v.endsWith("Z")) return false
  const m = UTC_INSTANT_RE.exec(v)
  return m !== null && isCalendarDate(Number(m[1]), Number(m[2]), Number(m[3])) && Number(m[4]) <= 23 && Number(m[5]) <= 59 && Number(m[6]) <= 59
}

function httpsHost(v: string): string {
  if (!v.startsWith("https://") || !URL.canParse(v)) return ""
  const url = new URL(v)
  return url.username || url.password ? "" : url.hostname.replace(/\.$/, "")
}

const isUcumHost = (host: string): boolean => host === "ucum.org" || host.endsWith(".ucum.org")

function citedFile(root: string, path: string): boolean {
  return !path.includes("\\") && path.split("/").every(p => p !== "" && p !== "." && p !== "..") && isRegularFile(join(root, path))
}

function loadJson(root: string, path: string): Effect.Effect<JsonRecord, AppError> {
  return Effect.gen(function* () {
    const text = yield* readFileText(path)
    const parsed = yield* Effect.try({
      try: () => JSON.parse(text) as unknown,
      catch: cause => new ScriptError({ message: `${relative(root, path)}: invalid JSON: ${String(cause)}` }),
    })
    return isRec(parsed) ? parsed : yield* Effect.fail(new ScriptError({ message: `${relative(root, path)}: expected object` }))
  })
}

function parseExportedSymbols(libText: string): ReadonlySet<string> {
  const symbols = new Set<string>()
  for (const m of libText.matchAll(/pub\s+use\s+[A-Za-z0-9_:]+\s*::\s*\{([^}]+)\}/g)) {
    for (const item of (m[1] ?? "").split(",")) {
      const name = (item.trim().split(/\s+as\s+/).at(-1) ?? "").trim()
      if (name) symbols.add(name)
    }
  }
  for (const m of libText.matchAll(/pub\s+(?:use\s+[A-Za-z0-9_:]+::|(?:async\s+)?fn\s+)([A-Za-z0-9_]+)/g)) if (m[1]) symbols.add(m[1])
  return symbols
}

export function checkOntologyVerification(
  root: string = ROOT,
): Effect.Effect<{ readonly bundles: readonly BundleReport[]; readonly totalObligations: number }, AppError> {
  return Effect.gen(function* () {
    const errors: string[] = []
    const fail = (cond: boolean, msg: string): void => { if (cond) errors.push(msg) }
    const records = (value: unknown, label: string): readonly JsonRecord[] => {
      if (!Array.isArray(value)) {
        errors.push(`${label}: expected object array`)
        return []
      }
      return value.flatMap((item, index) => {
        if (isRec(item)) return [item]
        errors.push(`${label}[${index}]: expected object`)
        return []
      })
    }
    const strings = (value: unknown, label: string): readonly string[] =>
      Array.isArray(value)
        ? value.flatMap(item => typeof item === "string" && item.trim() ? [item] : (errors.push(`${label}: invalid entry`), []))
        : (errors.push(`${label}: expected string array`), [])
    const pin = (absPath: string, sha: string, label: string): Effect.Effect<void, AppError> =>
      Effect.gen(function* () {
        if (!SHA256_RE.test(sha)) return void errors.push(`${label}: invalid sha256 pin`)
        if (!existsSync(absPath)) return void errors.push(`${label}: missing file ${relative(root, absPath)}`)
        const actual = yield* sha256File(absPath)
        fail(actual !== sha, `${label}: sha256 mismatch (expected ${sha}, got ${actual})`)
      })

    const ontologyRoot = join(root, "verification/ontology")
    const retiredReport = join(ontologyRoot, "packs/company-commerce-v0/semantic-check-report.json")
    fail(existsSync(retiredReport), `${relative(root, retiredReport)}: retired report must not exist`)

    const exportedSymbols = parseExportedSymbols(yield* readFileText(join(root, "crates/norn-checker/src/lib.rs")))
    const registry = yield* loadJson(root, join(ontologyRoot, "registry-v0.json"))
    const sharedFixtures = records(registry.sharedFixtures, "registry.sharedFixtures")
    const fixturePaths = new Set(sharedFixtures.map(f => str(f.path)))
    fail(sharedFixtures.length === 0, "registry-v0.json: missing sharedFixtures")
    for (const f of sharedFixtures) yield* pin(join(root, str(f.path)), str(f.sha256), `registry.sharedFixtures[${str(f.path)}]`)
    const toolLock = rec(registry.toolLock)
    const toolLockRel = str(toolLock.path)
    yield* pin(join(root, toolLockRel), str(toolLock.sha256), "registry.toolLock")

    const bundlesRaw = records(registry.bundles, "registry.bundles")
    const packIds = new Set(bundlesRaw.map(b => str(b.packId)))
    fail(packIds.has("") || packIds.size !== bundlesRaw.length, "registry-v0.json: missing or duplicate packId")
    for (const id of REQUIRED_OBLIGATIONS.keys()) fail(!packIds.has(id), `registry-v0.json: missing bundle ${id}`)
    const reports: BundleReport[] = []
    let totalObligations = 0

    for (const bundle of bundlesRaw) {
      const [packId, packVersion, dir, artifacts] = [str(bundle.packId), str(bundle.packVersion), join(root, str(bundle.directory)), rec(bundle.artifacts)]
      fail(artifacts.semanticReport !== undefined, `${packId}: registry must not pin retired semanticReport`)
      const [paths, shas] = [new Map<string, string>(), new Map<string, string>()]
      for (const [key, entry] of Object.entries(artifacts)) {
        if (key === "semanticReport") continue
        if (!isRec(entry)) { errors.push(`${packId}: invalid registry artifact entry ${key}`); continue }
        const [abs, sha] = [join(dir, str(entry.path)), str(entry.sha256)]
        paths.set(key, abs)
        shas.set(key, sha)
        yield* pin(abs, sha, `${packId}.registry.${key}`)
      }
      for (const key of REQUIRED_ARTIFACTS) fail(!paths.has(key), `${packId}: missing registry artifact ${key}`)
      const [canonicalPath, contractPath, obligationsPath] = [paths.get("canonical"), paths.get("projectionContract"), paths.get("proofObligations")]
      if (!canonicalPath || !contractPath || !obligationsPath || !paths.has("owl") || !paths.has("shacl")) continue

      const [pack, contract, obligationsDoc] = [yield* loadJson(root, canonicalPath), yield* loadJson(root, contractPath), yield* loadJson(root, obligationsPath)]
      const [payload, owlProj, shaclProj, diff] = [rec(pack.payload), rec(contract.owlProjection), rec(contract.shaclProjection), rec(contract.semanticDifferential)]
      for (const [name, doc] of [["pack.json", payload], ["projection-contract.json", contract], ["proof-obligations.json", obligationsDoc]] as const) {
        fail(str(doc.packId) !== packId || str(doc.packVersion) !== packVersion, `${packId}: ${name} packId/packVersion mismatch`)
      }
      for (const [label, rel, sha, regKey] of [
        ["canonicalArtifact", str(contract.canonicalArtifact), str(contract.canonicalArtifactSha256), "canonical"],
        ["owlProjection", str(owlProj.path), str(owlProj.sha256), "owl"],
        ["shaclProjection", str(shaclProj.path), str(shaclProj.sha256), "shacl"],
      ] as const) {
        yield* pin(join(dir, rel), sha, `${packId}.projectionContract.${label}`)
        fail(sha !== shas.get(regKey), `${packId}: projectionContract.${label} sha256 drifts from registry`)
      }
      fail(!citedFile(root, str(contract.reproductionChecker)), `${packId}: stale reproductionChecker`)
      for (const f of ["checker", "fixture", "toolLock"] as const) fail(!citedFile(root, str(diff[f])), `${packId}: stale semanticDifferential.${f}`)
      fail(!fixturePaths.has(str(diff.fixture)), `${packId}: semanticDifferential.fixture not pinned in sharedFixtures`)
      fail(str(diff.toolLock) !== toolLockRel, `${packId}: semanticDifferential.toolLock drifts from registry.toolLock`)

      const lifecycle = str(pack.lifecycle)
      fail(!lifecycle || str(bundle.lifecycle) !== lifecycle, `${packId}: registry lifecycle disagrees with pack.json`)
      const sourcesArr = records(payload.sources, `${packId}.sources`)
      const sourcesById = new Map(sourcesArr.map(s => [str(s.sourceId), s]))
      fail(sourcesById.has("") || sourcesById.size !== sourcesArr.length, `${packId}: missing or duplicate sourceId`)
      const unauthenticatedRemoteSources: string[] = []
      for (const s of sourcesArr) {
        fail(s.importer !== undefined && !isRec(s.importer), `${packId}: source ${str(s.sourceId)} has invalid importer`)
        const referenceOnly = s.importMode === "map_only" || s.importMode === "study_only"
        if (s.importMode === "map_only") unauthenticatedRemoteSources.push(str(s.sourceId))
        for (const f of records(s.files === undefined ? [] : s.files, `${packId}.source[${str(s.sourceId)}].files`)) {
          const p = str(f.path)
          const label = `${packId}.source[${str(s.sourceId)}].${p}`
          if (referenceOnly) {
            fail(!httpsHost(p) || !SHA256_RE.test(str(f.sha256)), `${label}: reference-only files require remote HTTPS and a sha256 pin`)
          } else if (isRemote(p) || !citedFile(root, p)) {
            errors.push(`${label}: expected a vendored file`)
          } else {
            yield* pin(join(root, p), str(f.sha256), label)
          }
        }
      }

      const termsArr = records(payload.terms, `${packId}.terms`)
      const shapesArr = records(payload.shapes, `${packId}.shapes`)
      const idArr = records(contract.identityMappings, `${packId}.identityMappings`)
      const mappingsArr = records(payload.mappings, `${packId}.mappings`)
      const [terms, shapes, identity] = [new Map(termsArr.map(t => [str(t.termId), t])), new Map(shapesArr.map(s => [str(s.termId), s])), new Map(idArr.map(i => [str(i.termId), i]))]
      fail(
        termsArr.length !== terms.size || shapesArr.length !== shapes.size || idArr.length !== identity.size || identity.size !== terms.size || identity.size !== shapes.size ||
        ![...identity.entries()].every(([k, v]) => terms.has(k) && shapes.has(k) && str(v.owlIri) && str(v.shapeIri)),
        `${packId}: identityMappings do not match pack terms and shapes 1-to-1`,
      )
      for (const [id, t] of terms) fail(str(t.semanticAuthority) !== "semantic_only", `${packId}: term ${id} is not semantic_only`)
      const shapeFields = new Map<string, readonly JsonRecord[]>()
      for (const [id, s] of shapes) {
        fail(s.closed !== true, `${packId}: shape ${id} is not closed`)
        const fields = records(s.fields, `${packId}.shapes[${id}].fields`)
        fail(fields.length === 0, `${packId}: shape ${id} has no fields`)
        shapeFields.set(id, fields)
      }

      let unreviewedMappings = 0
      let exactMatchMappings = 0
      const byId = new Map(mappingsArr.map(m => [str(m.mappingId), m]))
      fail(byId.has("") || byId.size !== mappingsArr.length, `${packId}: missing or duplicate mappingId`)
      const activeIris: string[] = []
      for (const m of mappingsArr) {
        const [mId, by, srcId, relation] = [str(m.mappingId), str(m.reviewedBy), str(m.sourceId), str(m.relation)]
        fail(!ALLOWED_RELATIONS.has(relation), `${packId}: invalid relation for ${mId}`)
        fail(!terms.has(str(m.termId)), `${packId}: unknown term for ${mId}`)
        const confidence = m.confidenceBasisPoints
        fail(typeof confidence !== "number" || !Number.isInteger(confidence) || confidence < 0 || confidence > 10_000,
          `${packId}: invalid confidenceBasisPoints for ${mId}`)
        fail(by === "principal.synthetic-reviewer", `${packId}: mapping ${mId} must not use principal.synthetic-reviewer`)
        if (by === "unreviewed") unreviewedMappings++
        else fail(!isReviewer(by), `${packId}: invalid reviewer for ${mId}`)
        fail(typeof m.reviewedAt !== "string" || !isUtcInstant(m.reviewedAt), `${packId}: invalid reviewedAt for ${mId}`)
        const evidenceRefs = strings(m.evidenceRefs, `${packId}.mappings[${mId}].evidenceRefs`)
        fail(evidenceRefs.length === 0, `${packId}: mapping ${mId} requires non-empty evidenceRefs`)
        const hasRatifiedBy = m.ratifiedBy !== undefined
        const hasRatifiedAt = m.ratifiedAt !== undefined
        fail(hasRatifiedBy !== hasRatifiedAt, `${packId}: mapping ${mId} must pair ratifiedBy and ratifiedAt`)
        if (hasRatifiedBy) {
          fail(
            typeof m.ratifiedBy !== "string" || m.ratifiedBy === "principal.synthetic-reviewer" || !isReviewer(m.ratifiedBy),
            `${packId}: invalid or synthetic ratifiedBy for ${mId}`,
          )
        }
        if (hasRatifiedAt) {
          fail(typeof m.ratifiedAt !== "string" || !isUtcInstant(m.ratifiedAt), `${packId}: invalid ratifiedAt for ${mId}`)
        }
        if (relation === "exact_match") {
          exactMatchMappings++
          fail(!hasRatifiedBy || !hasRatifiedAt, `${packId}: exact_match mapping ${mId} requires ratifiedBy and ratifiedAt`)
          fail(str(terms.get(str(m.termId))?.status) !== "active", `${packId}: exact_match mapping ${mId} requires an active term`)
        }
        const src = sourcesById.get(srcId)
        fail(!src || str(src.importMode) === "study_only", `${packId}: mapping ${mId} cites unknown or study_only source ${srcId}`)
        if (m.supersededByMappingId === undefined) activeIris.push(str(m.externalIri))
        else {
          const next = byId.get(str(m.supersededByMappingId))
          fail(!next || next === m || next.supersededByMappingId !== undefined || next.termId !== m.termId || next.sourceId !== srcId,
            `${packId}: invalid supersededByMappingId for ${mId}`)
        }
      }
      fail(activeIris.length !== new Set(activeIris).size, `${packId}: duplicate active mapping externalIri`)
      fail(unreviewedMappings > 0 && lifecycle !== "proposed", `${packId}: unreviewed pack must stay lifecycle=proposed`)
      fail((lifecycle === "proposed" || unreviewedMappings > 0) && str(bundle.admission).startsWith("admitted"), `${packId}: proposed/unreviewed pack cannot claim admission`)

      const forbidden = new Set(strings(contract.forbiddenUses, `${packId}.forbiddenUses`))
      for (const req of BASE_FORBIDDEN) fail(!forbidden.has(req), `${packId}: forbiddenUses missing ${req}`)
      if (packId === "norn.ontology-pack.quantity-units") {
        for (const req of QUANTITY_FORBIDDEN) fail(!forbidden.has(req), `${packId}: forbiddenUses missing ${req}`)
        for (const flag of QUANTITY_BOUNDARY) fail(rec(contract.quantityBoundary)[flag] !== false, `${packId}: quantityBoundary.${flag} must be false`)

        const ucumSource = sourcesById.get("source.ucum")
        fail(!ucumSource, `${packId}: missing required study_only source source.ucum`)
        for (const s of sourcesArr) {
          const sId = str(s.sourceId)
          const sHost = httpsHost(str(s.canonicalUrl))
          if (sId === "source.ucum" || sId.toLowerCase().includes("ucum") || isUcumHost(sHost)) {
            fail(str(s.importMode) !== "study_only", `${packId}: UCUM source ${sId} must remain importMode=study_only`)
            fail(str(s.redistribution) !== "reference_only", `${packId}: UCUM source ${sId} must remain redistribution=reference_only`)
            fail(s.importer !== undefined, `${packId}: UCUM source ${sId} must not declare an importer`)
            fail(Array.isArray(s.files) && s.files.length > 0, `${packId}: UCUM source ${sId} must not declare vendored or mapped files`)
            fail(
              !str(s.releaseId).trim() || !str(s.license).trim() || !isDate(str(s.releasedAt)) || !isDate(str(s.retrievedAt)) || str(s.releasedAt) > str(s.retrievedAt) || !isUcumHost(sHost),
              `${packId}: UCUM source ${sId} has invalid reference metadata`,
            )
          }
        }

        const qudtSource = sourcesById.get("source.qudt")
        const qudtProvenancePath = paths.get("qudtProvenance")
        fail(!qudtSource, `${packId}: missing required map_only source source.qudt`)
        fail(!qudtProvenancePath, `${packId}: missing registry artifact qudtProvenance`)
        if (qudtSource) {
          fail(str(qudtSource.importMode) !== "map_only", `${packId}: source.qudt must remain importMode=map_only`)
          fail(str(qudtSource.redistribution) !== "reference_only", `${packId}: source.qudt must remain redistribution=reference_only`)
          fail(qudtSource.importer !== undefined, `${packId}: source.qudt must not declare an importer`)
          const qudtReleaseId = str(qudtSource.releaseId)
          const releaseParts = qudtReleaseId.split("@")
          const qudtTag = releaseParts.length === 2 ? (releaseParts[0] ?? "") : ""
          const qudtCommit = releaseParts.length === 2 ? (releaseParts[1] ?? "") : ""
          fail(!qudtTag || !(GIT_SHA_RE.test(qudtCommit) || SHA256_RE.test(qudtCommit)), `${packId}: source.qudt releaseId must be <release>@<commit>`)
          const qudtUrl = str(qudtSource.canonicalUrl)
          fail(
            !httpsHost(qudtUrl) || !str(qudtSource.license).trim() || !isDate(str(qudtSource.releasedAt)) || !isDate(str(qudtSource.retrievedAt)) || str(qudtSource.releasedAt) > str(qudtSource.retrievedAt),
            `${packId}: source.qudt has invalid provenance metadata`,
          )
          const pins = [qudtTag, qudtCommit]
          fail(!pins.some(pin => qudtUrl === `${QUDT_REPO}/tree/${pin}`), `${packId}: source.qudt canonicalUrl drifts from releaseId`)
          fail(mappingsArr.length === 0, `${packId}: quantity-units pack has no QUDT mappings`)
          for (const m of mappingsArr) {
            const id = str(m.mappingId)
            fail(m.sourceId !== "source.qudt" || httpsHost(str(m.externalIri)) !== "qudt.org",
              `${packId}: mapping ${id} must cite source.qudt and a QUDT term`)
            const refs = strings(m.evidenceRefs, `${packId}.mappings[${id}].evidenceRefs`)
            const blobs = refs.filter(ref => ref.startsWith(`${QUDT_REPO}/blob/`))
            fail(refs.some(ref => isUcumHost(httpsHost(ref))), `${packId}: mapping ${id} evidenceRefs must not reference UCUM`)
            fail(!blobs.length || blobs.some(ref => !pins.some(pin => ref.startsWith(`${QUDT_REPO}/blob/${pin}/`))),
              `${packId}: mapping ${id} requires QUDT evidence at the declared release`)
          }
          if (qudtProvenancePath) {
            const qudtProvenance = yield* loadJson(root, qudtProvenancePath)
            fail(str(qudtProvenance.manifest_version) !== "norn.verification.sources.v1", `${packId}: qudt-provenance.json has unsupported manifest_version`)
            fail(!isDate(str(qudtProvenance.retrieved_at)) || str(qudtProvenance.retrieved_at) !== str(qudtSource.retrievedAt), `${packId}: qudt-provenance.json retrieved_at drifts from source.qudt.retrievedAt`)
            const provSources = records(qudtProvenance.sources, `${packId}.qudtProvenance.sources`)
            const qudtProvs = provSources.filter(s => str(s.id) === "SRC-QUDT")
            fail(qudtProvs.length !== 1, `${packId}: qudt-provenance.json must define exactly one SRC-QUDT source`)
            const prov = qudtProvs[0]
            if (qudtProvs.length === 1 && prov) {
              fail(str(prov.locator) !== qudtUrl, `${packId}: qudt-provenance.json locator drifts from source.qudt.canonicalUrl`)
              fail(str(prov.commit) !== qudtCommit, `${packId}: qudt-provenance.json commit drifts from source.qudt.releaseId`)
              fail(str(prov.version) !== `${qudtTag} (${str(qudtSource.releasedAt)})`, `${packId}: qudt-provenance.json version drifts from source.qudt releaseId/releasedAt`)
              fail(str(prov.license) !== str(qudtSource.license), `${packId}: qudt-provenance.json license drifts from source.qudt.license`)
              fail(str(prov.intake) !== "map-vocabulary", `${packId}: qudt-provenance.json SRC-QUDT intake must be map-vocabulary`)
              const provRefs = records(prov.refs, `${packId}.qudtProvenance.SRC-QUDT.refs`)
              fail(provRefs.length === 0 || provRefs.some(r => !str(r.path).trim() || !str(r.purpose).trim()), `${packId}: qudt-provenance.json SRC-QUDT refs must be non-empty`)
            }
          }
        }
      }
      if (packId === "norn.ontology-pack.company-commerce") {
        for (const [termId, iri] of REQUIRED_COMMERCE) fail(!terms.has(termId) || !shapes.has(termId) || !mappingsArr.some(m => m.termId === termId && m.externalIri === iri), `${packId}: missing required mapping ${termId} -> ${iri}`)
        const li = shapeFields.get("norn.commerce.order")?.find(f => f.fieldId === "lineItems")
        fail(!li || li.valueType !== "term_ref" || li.minCount !== 1 || li.maxCount !== 100 || li.targetTermId !== "norn.commerce.order-item", `${packId}: Order.lineItems must require 1..=100 OrderItem term_ref values`)
        for (const name of ["shopify-categories.toy-1.json", "shopify-attributes.toy-1.json"]) {
          const abs = join(dir, name)
          const size = yield* Effect.try({ try: () => statSync(abs).size, catch: cause => new ScriptError({ message: `${relative(root, abs)}: ${String(cause)}` }) })
          fail(size > MAX_DERIVED_BYTES, `${packId}: ${name} exceeds 5 MiB (${size} bytes)`)
        }
      }

      const vocabList = strings(obligationsDoc.statusVocabulary, `${packId}.statusVocabulary`)
      fail(vocabList.length === 0, `${packId}: empty statusVocabulary`)
      for (const s of vocabList) fail(!ALLOWED_STATUSES.has(s), `${packId}: unsupported statusVocabulary entry ${s}`)
      const [vocab, obligations] = [new Set(vocabList), records(obligationsDoc.obligations, `${packId}.obligations`)]
      fail(obligations.length === 0, `${packId}: proof-obligations.json has no obligations`)
      totalObligations += obligations.length

      const mappingProvenanceId = MAPPING_PROVENANCE_OBLIGATIONS.get(packId)
      const [seenIds, statusCounts, evidenceClassCounts] = [new Set<string>(), {} as Record<string, number>, {} as Record<string, number>]
      for (const ob of obligations) {
        const [obId, status, claim, residual] = [str(ob.obligationId), str(ob.status), str(ob.claim), str(ob.residual)]
        const [implementedBy, evidence, classes] = [strings(ob.implementedBy, `${packId}/${obId}.implementedBy`), strings(ob.evidence, `${packId}/${obId}.evidence`), strings(ob.evidenceClasses, `${packId}/${obId}.evidenceClasses`)]
        const openGap = classes.includes("open_gap")
        fail(!obId || seenIds.has(obId), `${packId}: missing or duplicate obligationId ${obId}`)
        seenIds.add(obId)
        fail(!claim.trim(), `${packId}/${obId}: empty claim`)
        fail(!vocab.has(status) || !ALLOWED_STATUSES.has(status), `${packId}/${obId}: invalid status ${status}`)
        statusCounts[status] = (statusCounts[status] ?? 0) + 1
        fail(classes.length === 0, `${packId}/${obId}: missing evidenceClasses`)
        fail(ob.residual !== undefined && (typeof ob.residual !== "string" || !ob.residual.trim()), `${packId}/${obId}: invalid residual`)
        fail(FULL_CLAIMS.has(status) && (openGap || !classes.includes("runtime_enforcement") || !implementedBy.length || !evidence.length),
          `${packId}/${obId}: executable claims require implementation and runtime evidence without an open gap`)
        fail(classes.includes("runtime_enforcement") && !implementedBy.some(ref => ref.startsWith("norn_checker::") && exportedSymbols.has(ref.slice("norn_checker::".length))),
          `${packId}/${obId}: runtime enforcement requires a checker export in implementedBy`)
        fail(status === "verified_mapping_arithmetic_and_runtime" && (obId !== mappingProvenanceId || !classes.includes("checked_mapping_arithmetic")),
          `${packId}/${obId}: verified mapping claims require the registered mapping-provenance obligation and checked_mapping_arithmetic`)
        for (const c of classes) { fail(!ALLOWED_CLASSES.has(c), `${packId}/${obId}: unknown evidenceClass ${c}`); evidenceClassCounts[c] = (evidenceClassCounts[c] ?? 0) + 1 }
        fail(RESIDUAL_REQUIRED.has(status) && !residual.trim(), `${packId}/${obId}: status ${status} requires residual`)
        for (const ref of [...implementedBy, ...evidence]) {
          if (ref.startsWith("norn_checker::")) fail(!exportedSymbols.has(ref.slice("norn_checker::".length)), `${packId}/${obId}: stale norn_checker symbol ${ref}`)
          else fail(!citedFile(root, ref), `${packId}/${obId}: stale or non-path evidence ref ${ref}`)
        }
        if (classes.includes("checked_mapping_arithmetic")) {
          fail(obId !== mappingProvenanceId, `${packId}/${obId}: checked_mapping_arithmetic is only valid for the registered mapping-provenance obligation`)
          fail(
            !MAPPING_ARITHMETIC_IMPL_REFS.every(ref => implementedBy.includes(ref)),
            `${packId}/${obId}: checked_mapping_arithmetic requires mapping_core.rs, mapping.rs, and norn_checker::validate_ontology_pack in implementedBy`,
          )
          fail(
            !MAPPING_ARITHMETIC_EVIDENCE_REFS.every(ref => evidence.includes(ref)),
            `${packId}/${obId}: checked_mapping_arithmetic requires mapping_core.rs and mapping.rs in evidence`,
          )
        }
        fail(exactMatchMappings > 0 && status === "open_no_exact_mapping_claims_v0", `${packId}/${obId}: pack with exact_match mappings cannot claim open_no_exact_mapping_claims_v0`)
        fail(unreviewedMappings > 0 && (FULL_CLAIMS.has(status) || !openGap), `${packId}/${obId}: unreviewed proposal cannot claim ${status} without open_gap`)
        fail(unauthenticatedRemoteSources.length > 0 && (obId.endsWith(".pinned-sources") || obId.endsWith(".qudt-pin")) && (FULL_CLAIMS.has(status) || !openGap), `${packId}/${obId}: unauthenticated remote source pin cannot claim ${status} without open_gap`)
        for (const [suffix, allowed] of SUFFIX_RULES) fail(obId.endsWith(suffix) && (!allowed.has(status) || !openGap), `${packId}/${obId}: ${suffix} must be ${[...allowed].join("|")} with open_gap`)
        fail(implementedBy.includes("verification/ontology/scripts/validate-semantics.ts") && (!OPEN_OR_SAMPLED.has(status) || !classes.includes("sampled_semantics") || !openGap), `${packId}/${obId}: validate-semantics.ts only backs sampled_external_semantics or open_gap`)
      }
      for (const id of REQUIRED_OBLIGATIONS.get(packId) ?? []) {
        fail(!seenIds.has(id), `${packId}: missing obligation ${id}`)
      }
      reports.push({ packId, lifecycle, obligationCount: obligations.length, unreviewedMappings, unauthenticatedRemoteSources, statusCounts, evidenceClassCounts })
    }

    if (errors.length > 0) return yield* Effect.fail(new ScriptError({ message: `ontology verification failed:\n- ${errors.join("\n- ")}` }))
    return { bundles: reports, totalObligations }
  })
}

const main: Effect.Effect<void, AppError> = Effect.gen(function* () {
  yield* writeLine(JSON.stringify({ status: "ok", ...(yield* checkOntologyVerification()) }, null, 2))
})

if (import.meta.main) await Effect.runPromise(runMain(main))
