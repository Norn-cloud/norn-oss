export const historyLimit = 32
export const screenLimit = 24
export const lastRevision = 2147483647

export function revisionStep(current: number, base: number, merge: boolean, available: boolean, size: number, same: boolean) {
  if (!Number.isSafeInteger(base) || base < 0 || base > lastRevision) return "invalid"
  if (current !== base && (!merge || base === 0 || base > current || current-base >= historyLimit)) return "conflict"
  if (base > 0 && !available) return "conflict"
  if (!current && size >= screenLimit) return "full"
  if (current && same) return "retry"
  return current === lastRevision ? "exhausted" : "write"
}

export type Ticket = { id: string; ticket: string }
export type Request<T extends Ticket> =
  | { kind: "refresh" }
  | { kind: "preview"; draft: T }
  | { kind: "save" | "dismiss"; id: string; ticket: string }

export function draftStep<T extends Ticket>(saved: readonly string[], pending: readonly T[], request: Request<T>) {
  const ids = new Set(saved)
  const drafts = [...pending]
  if (saved.length + drafts.length > screenLimit || drafts.some(d => ids.has(d.id)))
    throw Error("Inconsistent draft reservations")
  if (request.kind === "refresh") return { drafts, accepted:true }
  if (request.kind === "preview") {
    const { draft } = request
    if (saved.length + drafts.length >= screenLimit || ids.has(draft.id) || drafts.some(d => d.id === draft.id))
      return { drafts, accepted:false }
    return { drafts:[...drafts,draft], accepted:true }
  }
  const match = drafts.find(d => d.id === request.id && d.ticket === request.ticket)
  if (!match) return { drafts, accepted:false }
  return { drafts:drafts.filter(d => d !== match), accepted:true, save:request.kind === "save" ? match : undefined }
}
