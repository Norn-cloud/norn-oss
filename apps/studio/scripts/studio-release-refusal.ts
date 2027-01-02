import { isDeepStrictEqual } from "node:util"
import type { NativeRequest } from "./studio-compile.ts"
import type { Preview } from "./studio-store.ts"

export class DefinitionsBusy extends Error {}
export class DefinitionsTooLarge extends Error {}
export class DefinitionsNeedApproval extends Error {}
export class ChangeUnknown extends Error {}

export function cellRefusal(data: Readonly<Record<string,unknown>>, reviewed: boolean) {
  if (data.code === "defs.live_data_refused")
    return Error("Stored records fail a new requirement. Review required fields and workflow stages before publishing. Your draft is saved and live records are unchanged.")
  if (data.code === "defs.migration_refused")
    return Error("Stored records cannot move to this model. Review field types and required values before publishing.")
  if (data.code === "defs.stale")
    return Error("The installed definitions, records or access changed. Review the draft again.")
  if (data.code === "defs.busy")
    return new DefinitionsBusy("A definition change is still being checked. Try again in a moment. Your draft is saved.")
  if (data.code === "defs.needs_approval")
    return new DefinitionsNeedApproval("A second person must approve this release.")
  if (data.code === "defs.change_unknown")
    return new ChangeUnknown("This change is no longer waiting. Reload the releases.")
  if (data.code === "defs.needs_fresh_review")
    return Error("Records, access or definitions changed after the review. Nothing was published. Check the change again.")
  if (data.code === "defs.approver_not_independent")
    return Error("Someone else who could already publish before this was proposed must approve it.")
  if (data.code === "defs.set_too_large")
    return new DefinitionsTooLarge("This change would make the workspace's definitions too large. Make the change smaller and review it again. Your draft is saved.")
  if (reviewed)
    return Error("The cell could not admit a snapshot-bound release. Check the installed version, access and model. Your draft is saved.")
  const cause = typeof data.message === "string" ? data.message.slice(0,480) : "Review the model and the installed data."
  const diagnostic = Array.isArray(data.diagnostics) ? data.diagnostics.find(d=>typeof d?.message==="string") : undefined
  const reason = diagnostic ? String(diagnostic.message).slice(0,320) : cause
  if (/unknown interface '(?:source[.]Synced|core[.]Process|canon[.]Catalog)'/.test(reason))
    return Error("This workspace needs a foundation upgrade before publication. Keep the existing records and ask your operator to review the cell. " + reason)
  return Error("The cell declined this definition change. " + reason)
}

export async function recheckReview(previews: Map<string,Preview>, actor: string, preview: Preview, native: NativeRequest) {
  const {artifacts,plan,impactContext} = preview
  if (!plan.impactSnapshot) return
  try {
    const result = await native("plan",artifacts,plan.baseVersion,{impactContext,expectedSnapshot:plan.impactSnapshot})
    if (!isDeepStrictEqual(result,plan)) throw Error("The comparison changed.")
  } catch (error) {
    if (!(error instanceof DefinitionsBusy) && previews.get(actor)===preview) previews.delete(actor)
  }
}

export function publicationFailure(previews: Map<string,Preview>, actor: string, error: unknown) {
  if (error instanceof DefinitionsBusy) return error
  previews.delete(actor)
  return error instanceof DefinitionsTooLarge ? error : Error("Publication failed. Your saved draft is still available.")
}
