import { operations as receivablesPolicy } from "../exact/receivables.norn.ts"
import { cashOperations } from "../exact/cash-desk.norn.ts"

type NativeGrant = { readonly kind: "action"; readonly actionId: string } | string
type NativePolicy = {
  readonly grants: Readonly<Record<string, readonly NativeGrant[]>>
  readonly reveal: Readonly<Record<string, readonly string[]>>
  readonly declassify: Readonly<Record<string, readonly string[]>>
  readonly abac: { readonly makerChecker?: readonly { readonly action: { readonly actionId: string }; readonly requesterField: string }[] } | null
}

export const staticPolicies: Record<string, NativePolicy> = {
  receivables: receivablesPolicy as NativePolicy,
  "cash-count": cashOperations as NativePolicy,
}
