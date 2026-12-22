type JsonObject = Record<string, unknown>
type DiagnosticLine = { code: string; message: string }
const MAX_DETAILS = 20
const own = (value: JsonObject, key: string) => Object.hasOwn(value, key)
function object(value: unknown): JsonObject | null {
  return value !== null && typeof value === "object" && !Array.isArray(value) ? value as JsonObject : null
}
function array(value: unknown): unknown[] { return Array.isArray(value) ? value : [] }
function text(value: unknown, fallback = ""): string { return typeof value === "string" && value.trim() ? value.trim() : fallback }
function unique<T>(values: T[], key: (value: T) => string): T[] {
  const seen = new Set<string>()
  return values.filter(value => {
    const id = key(value)
    if (seen.has(id)) return false
    seen.add(id)
    return true
  })
}
export type WriteGap = { action: string; object: string; type: string }

const spelled = (id: string) => (id.split(".").at(-1) ?? id).replace(/([a-z0-9])([A-Z])/g, "$1 $2").replaceAll("_", " ").toLowerCase().replace(/^./, first => first.toUpperCase())
function declaredActions(artifacts: unknown[]) {
  return new Set(artifacts.map(object).flatMap(value => {
    const data = value && payload(value), action = object(object(object(data?.extensions)?.["norn.v2/1.0.0"])?.action), contract = object(action?.contract)
    return [text(contract?.actionId), text(data?.actionId)].filter(Boolean)
  }))
}
export function writeGaps(report: unknown, artifacts: unknown[]) {
  const rows = unique(checksOf(report).flatMap(checks => array(object(checks.redTeam)?.missingWritePolicies)).map(object)
    .filter((value): value is JsonObject => value !== null && !!text(value.actionId)), value => text(value.actionId) + "/" + text(value.objectType))
  const declared = declaredActions(artifacts), own: WriteGap[] = [], packs = new Map<string, WriteGap[]>()
  for (const row of rows) {
    const id = text(row.actionId), type = text(row.objectType), gap = { action: spelled(id), object: spelled(type), type }, pack = id.split(".")[0]!
    if (declared.has(id)) own.push(gap)
    else packs.set(pack, [...packs.get(pack) ?? [], gap])
  }
  return { own, packs: [...packs].map(([pack, gaps]) => spelled(pack) + " · " + gaps.map(gap => gap.action + " (" + gap.object + ")").join(", ")), count: rows.length }
}
export const isWriteGapLine = (line: DiagnosticLine, count: number) => line.code === "verification.analysis.advisory" && new RegExp("^redTeam reported " + count + " missingWritePolicies findings?$", "i").test(line.message)

function checksOf(report: unknown): JsonObject[] {
  const root = object(report)
  if (!root) return []
  const found: JsonObject[] = []
  const top = object(root.checks)
  if (top) found.push(top)
  for (const row of array(root.verification)) {
    const checks = object(object(row)?.checks)
    if (checks) found.push(checks)
  }
  if (object(root.redTeam) || object(root.anchoring)) found.push(root)
  return found
}
function readFindings(report: unknown): JsonObject[] {
  const found = checksOf(report).flatMap(checks => array(object(checks.redTeam)?.readScopeBroaderThanWrite))
    .map(object).filter((value): value is JsonObject => value !== null)
  return unique(found, value => JSON.stringify(value))
}
function anchorReports(report: unknown): JsonObject[] {
  return unique(checksOf(report).map(checks => object(checks.anchoring)).filter((value): value is JsonObject => value !== null), value => JSON.stringify(value))
}
function anchorFindings(reports: JsonObject[]): JsonObject[] {
  return unique(reports.flatMap(report => array(report.findings)).map(object)
    .filter((value): value is JsonObject => value !== null), value => JSON.stringify(value))
}
function baseState(report: unknown): "none" | "loaded" | "unknown" {
  const root = object(report)
  const receipt = object(root?.receipt)
  const artifactSet = object(receipt?.artifactSet)
  if (!artifactSet || !own(artifactSet, "base") || !Array.isArray(artifactSet.base)) return "unknown"
  return artifactSet.base.length ? "loaded" : "none"
}
function artifactId(value: JsonObject): string { return text(value.artifactId) }
function payload(value: JsonObject): JsonObject | null { return object(value.payload) }
function entityDefinition(value: JsonObject): JsonObject | null {
  const data = payload(value)
  const direct = object(data?.objectType)
  if (direct) return direct
  const v2 = object(object(data?.extensions)?.["norn.v2/1.0.0"])
  return object(v2?.object)
}
function stubInterfaceName(value: JsonObject): string {
  const data = payload(value)
  const extensions = object(data?.extensions)
  const v2 = object(extensions?.["norn.v2/1.0.0"])
  if (v2?.synthesizedStub !== true) return ""
  return text(object(data?.interface)?.name)
}
function declaredParents(value: JsonObject): string[] {
  const definition = entityDefinition(value)
  if (!definition) return []
  const parents = [
    ...array(definition.implements).filter((item): item is string => typeof item === "string"),
    ...(typeof definition.extends === "string" ? [definition.extends] : []),
  ]
  return unique(parents, parent => parent)
}
function constraintPhrase(raw: unknown): string {
  if (typeof raw !== "string") return ""
  if (raw.startsWith("scope:")) return `the ${raw.slice("scope:".length)} scope`
  if (raw.startsWith("allOf:")) {
    try {
      const condition = object(JSON.parse(raw.slice(6)))
      const resource = object(condition?.resource)
      if (resource) {
        const field = text(resource.name, "resource field")
        const op = text(resource.op)
        const value = object(resource.value)
        const principal = text(value?.principalAttribute)
        if (principal) {
          const comparison = op === "ne" ? "does not equal" : op === "eq" ? "equals" : `matches (${op || "comparison"})`
          return `the record's ${field} ${comparison} the acting subject's ${principal}`
        }
        return `the record's ${field} ${op || "matches"} ${JSON.stringify(resource.value)}`
      }
    } catch {}
  }
  return raw.slice(0, 240)
}
function countIn(message: string): number | null {
  const match = /\breported\s+(\d+)\b/i.exec(message)
  return match ? Number(match[1]) : null
}
function lineKind(line: DiagnosticLine): "read" | "anchoring" | "other" {
  const value = `${line.code} ${line.message}`.toLowerCase()
  if (value.includes("readscopebroaderthanwrite")) return "read"
  if (value.includes("anchoring") || value.includes("unanchored_object")) return "anchoring"
  return "other"
}
export function advisorySummary(line: DiagnosticLine): string {
  if (line.code !== "verification.analysis.advisory") return line.message
  const access = /^redTeam reported (\d+) readScopeBroaderThanWrite findings?$/i.exec(line.message)
  if (access) return access[1] + (access[1] === "1" ? " read permission is" : " read permissions are") + " broader than write access."
  const unruled = /^redTeam reported (\d+) missing(Read|Write)Policies findings?$/i.exec(line.message)
  if (unruled) return unruled[1] + (unruled[2]!.toLowerCase() === "read" ? unruled[1] === "1" ? " record type has" : " record types have"
    : unruled[1] === "1" ? " record change has" : " record changes have") + " no access rule of " + (unruled[1] === "1" ? "its" : "their") + " own."
  const lineage = /^anchoring reported (\d+) findings?(?: findings?)?$/i.exec(line.message)
  if (lineage) return lineage[1] + (lineage[1] === "1" ? " object needs" : " objects need") + " a lineage review."
  return line.message
}

function isLine(value: unknown): value is DiagnosticLine {
  const row = object(value)
  return !!row && typeof row.code === "string" && typeof row.message === "string"
}
function reportDiagnostics(report: unknown): JsonObject[] {
  const root = object(report)
  const diagnostics = object(root?.diagnostics)
  return array(diagnostics?.diagnostics).map(object).filter((value): value is JsonObject => value !== null)
}
function checkerStatus(report: unknown): string {
  const root = object(report)
  return typeof root?.admitted === "boolean" ? (root.admitted ? "admitted" : "not admitted") : "not reported"
}

export function findings(report: unknown, artifacts: unknown[], lines: DiagnosticLine[]): string[] {
  const out: string[] = []
  const details = new Set<"read" | "anchoring">()
  const reads = readFindings(report)
  if (reads.length) {
    details.add("read")
    out.push(`Static access analysis found ${reads.length} read scope mismatch${reads.length === 1 ? "" : "es"}. Review who can see a record and who can change it.`)
    for (const row of reads.slice(0, MAX_DETAILS)) {
      const objectType = text(row.objectType, "an object")
      const role = text(row.role, "an assigned role")
      const readRule = [text(row.readPolicyId), text(row.readRuleId)].filter(Boolean).join(" / ")
      const writeRules = array(row.writeRuleIds).map(value => text(value)).filter(Boolean)
      const constraints = array(row.missingConstraints).map(constraintPhrase).filter(Boolean)
      out.push(`${role} can read ${objectType}${readRule ? ` via ${readRule}` : ""}. Write rule${writeRules.length === 1 ? "" : "s"} ${writeRules.length ? writeRules.join(", ") : "for this type"} also require${writeRules.length === 1 ? "s" : ""} ${constraints.length ? constraints.join(" and ") : "a constraint not present in the read rule"}.`)
    }
    if (reads.length > MAX_DETAILS) out.push(`${reads.length - MAX_DETAILS} additional read scope finding(s) are available in the full checker report.`)
  }

  const reportAnchors = anchorReports(report)
  const anchors = anchorFindings(reportAnchors)
  const anchorCount = reportAnchors.reduce((maximum, row) => Math.max(maximum, typeof row.count === "number" ? row.count : 0), anchors.length)
  const unavailableAnchor = reportAnchors.find(row => typeof row.status === "string" && row.status !== "complete")
  if (unavailableAnchor) {
    out.push(`Static ontology analysis was unavailable (${text(unavailableAnchor.status)}). ${text(unavailableAnchor.error, "The analyzer did not provide a reason.")}`)
  }
  if (anchorCount || anchors.length) {
    details.add("anchoring")
    const state = baseState(report)
    const status = text(reportAnchors.find(row => typeof row.status === "string")?.status, "unknown")
    if (state === "none") out.push(`The checker found ${anchorCount} unresolved object lineage finding${anchorCount === 1 ? "" : "s"}. No independent base artifacts were loaded. Check against the base to confirm each relationship.`)
    else if (state === "loaded") out.push(`Static ontology analysis reports ${anchorCount || anchors.length} object lineage finding${(anchorCount || anchors.length) === 1 ? "" : "s"} against the loaded base artifacts (${status}).`)
    else out.push(`Static ontology analysis reports ${anchorCount || anchors.length} object lineage finding${(anchorCount || anchors.length) === 1 ? "" : "s"}. The report does not say whether independent base artifacts were loaded.`)
    const inputArtifacts = array(artifacts).map(object).filter((value): value is JsonObject => value !== null)
    const byId = new Map<string, JsonObject>()
    for (const item of inputArtifacts) {
      const id = artifactId(item)
      if (id) byId.set(id, item)
    }
    const stubs = new Set(inputArtifacts.map(stubInterfaceName).filter(Boolean))
    for (const row of anchors.slice(0, MAX_DETAILS)) {
      const id = text(row.artifactId, "an authored object")
      const artifact = byId.get(id)
      const parents = artifact ? declaredParents(artifact) : []
      const placeholders = parents.filter(parent => stubs.has(parent))
      const parentText = parents.length ? ` declares ${parents.join(", ")} as ${parents.length === 1 ? "a parent" : "parents"}` : " has no declared parent"
      const stubText = placeholders.length ? `. ${placeholders.join(", ")} ${placeholders.length === 1 ? "is a compiler-generated interface placeholder" : "are compiler-generated interface placeholders"} in this artifact set` : ""
      const unknownText = artifact ? "" : ". Source artifact details were unavailable"
      out.push(`${id}${artifact ? parentText : ""}${stubText}${unknownText}.`)
    }
    if (anchors.length > MAX_DETAILS) out.push(`${anchors.length - MAX_DETAILS} additional object lineage finding(s) are available in the full checker report.`)
    if (anchorCount > anchors.length) out.push(`The analyzer counted ${anchorCount} lineage findings but returned details for ${anchors.length}.`)
  }

  for (const row of reportDiagnostics(report)) {
    const severity = text(row.severity, "diagnostic")
    const code = text(row.code, "checker diagnostic")
    const artifact = text(row.artifactId)
    const message = text(row.message, "No diagnostic message was provided.")
    out.push(`${severity === "error" ? "Checker error" : severity === "warning" ? "Checker warning" : "Checker diagnostic"}${artifact ? ` for ${artifact}` : ""} (${code}) · ${message}`)
  }

  for (const line of array(lines).filter(isLine)) {
    const kind = lineKind(line)
    if (kind !== "other" && details.has(kind)) {
      const matching = kind === "read" ? reads.length : anchorCount || anchors.length
      const detailsComplete = kind === "read" || anchorCount === anchors.length
      const reported = countIn(line.message)
      if (detailsComplete && reported !== null && reported === matching) continue
    }
    out.push(`Plan diagnostic (${line.code}) · ${line.message}`)
  }

  const uniqueOut = unique(out, value => value)
  if (uniqueOut.length > 48) return [...uniqueOut.slice(0,47),`${uniqueOut.length - 47} more messages were omitted.`]
  if (uniqueOut.length) return uniqueOut
  const root = object(report)
  if (!root) return ["The checker provided no advisory report. The status of its findings is unknown."]
  const status = checkerStatus(report)
  return [`The checker reported ${status} with no additional advisory details.`]
}
