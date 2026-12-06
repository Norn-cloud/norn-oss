import { Schema } from "effect"

export const Finding = Schema.Struct({
  code: Schema.String,
  severity: Schema.String,
  message: Schema.String,
  span: Schema.optional(Schema.NullOr(Schema.Struct({ pointer: Schema.String }))),
  artifactId: Schema.optional(Schema.NullOr(Schema.String)),
})
export type Finding = typeof Finding.Type

export const CheckResult = Schema.Struct({
  admitted: Schema.Boolean,
  diagnostics: Schema.Struct({ diagnostics: Schema.Array(Finding) }),
})
export type CheckResult = typeof CheckResult.Type

export class CheckerAbsent extends Schema.TaggedError<CheckerAbsent>()("CheckerAbsent", { reason: Schema.String }) {}

export interface Origin {
  readonly pointer: string
  readonly node?: string
  readonly edge?: string
}

export interface Placed {
  readonly finding: Finding
  readonly node?: string
  readonly edge?: string
}

const STATE_FINDINGS: ReadonlySet<string> = new Set(["lifecycle.validation.unreachable_state", "lifecycle.validation.dead_end_state"])
const NAMED_STATE = /^state "([^"]+)"/

const within = (pointer: string, prefix: string): boolean => pointer === prefix || pointer.startsWith(`${prefix}/`)

export function place(findings: readonly Finding[], artifactId: string, origins: readonly Origin[], nodes: ReadonlySet<string>): Placed[] {
  return findings.map((finding) => {
    const about = finding.artifactId ?? null
    if (about !== null && about !== artifactId) return { finding }
    const named = STATE_FINDINGS.has(finding.code) ? NAMED_STATE.exec(finding.message)?.[1] : undefined
    if (named !== undefined && nodes.has(named)) return { finding, node: named }
    const pointer = finding.span?.pointer ?? ""
    const best = origins
      .filter((origin) => within(pointer, origin.pointer))
      .reduce<Origin | undefined>((longest, origin) => (longest === undefined || origin.pointer.length > longest.pointer.length ? origin : longest), undefined)
    return { finding, ...(best?.node === undefined ? {} : { node: best.node }), ...(best?.edge === undefined ? {} : { edge: best.edge }) }
  })
}

const keyOf = ({ code, artifactId, message }: Finding): string => `${code}\u0000${artifactId ?? ""}\u0000${message}`

export function introduced<T extends { readonly finding: Finding }>(current: readonly T[], baseline: readonly Finding[]): { readonly added: T[]; readonly standing: T[] } {
  const remaining = new Map<string, number>()
  for (const finding of baseline) remaining.set(keyOf(finding), (remaining.get(keyOf(finding)) ?? 0) + 1)
  const added: T[] = []
  const standing: T[] = []
  for (const item of current) {
    const left = remaining.get(keyOf(item.finding)) ?? 0
    if (left > 0) {
      remaining.set(keyOf(item.finding), left - 1)
      standing.push(item)
    } else added.push(item)
  }
  return { added, standing }
}
