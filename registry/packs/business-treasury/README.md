# Business treasury

This pack governs cash accounts, blind cash counts, payout commitments and immutable statement evidence. It reuses the party, facility, currency and information-marking definitions from Business Party and Organization.

| Object | Governed operations |
| --- | --- |
| `treasury.FinancialAccount` | Register a bank, till, petty-cash, collection, owner-current or vault account. An independent reconciler closes a cash shift against the reconciled inspection for that account and shift. |
| `treasury.FinancialAccountResource` | Provide the account's stable monetary reference for payouts and statement ingestion. Registration creates it together with the account. |
| `treasury.BankStatementLine` | A bank feed ingester records a provider or bank observation with its source version, digest and commit time. The runtime stamps the authenticated recorder. Each source system and reference pair is reserved once per organization and environment. |
| `treasury.PayoutCommitment` | Request, approve, dispatch, settle, fail or cancel a payout. The native commitment and payout lifecycles advance in one commit when both change. |
| `treasury.CashCountInspection` | Bind a count to the assigned cashier and shift. Submission stores a masked expected amount with the count and advances the account to counted. An independent reconciler reviews that snapshot and records the variance. |
| `treasury.TreasuryRule` | Record spend limits and dual-approval thresholds by entity, role and currency. These are normative records for policy consumers. |

Approval, dispatch and cancellation require a different principal from the requester. A dispatch atomically reserves its reference in the same immutable statement-evidence store used by bank imports. Imports reserve the `dispatch` namespace for that action. Settlement requires a separate debit observation with the same account, dispatch reference, currency and amount whose observation time falls between dispatch and recording. The recorder must be independent of the requester, dispatcher, and reconciler. The payout retains the evidence ID after settlement.

Direct account reads require the reconciler role and a counted or closed shift. Count submission stamps the authenticated cashier and checks the account assignment. Reconciliation checks independence even when a cashier also holds the reconciler role. Auditors can read payout and bank provenance, rules, and masked inspections. The counted, expected and variance amounts carry the same marking so an audit read cannot reconstruct the expected amount from the other values. A plain member has zero direct treasury read grants.

## Foundation behavior

- `core.Observation` has the happening role. `core.Evidence` resolves to the thing role. The statement line implements the observation interface and carries all four evidence fields because the checker rejects joint role inheritance.
- `protected` is reserved for create-time authenticated principal stamps. The account amount uses the scoped read rule and governed shift transition. The synchronous submission rule captures the inspection snapshot after the cashier submits the count. The inherited marking masks it on direct reads. The marking also applies that marking to the shift status written by closure. Payouts link to the stable monetary resource so closing a shift preserves payout eligibility.
- `gov.Inspection` supplies `conditional` for submitted counts and `passed` or `failed` after reconciliation. Its enum is inherited. A denied open-account read may appear as an opaque 404 for a caller who has account access in another shift state.
- The resource and commitment interfaces use `core.code` for currency. Registration also validates that code against `iso4217.currency_code`, and payout requests must match the linked account's currency.

## Verification

See the [registry verification commands](../../README.md#verify-the-business-packs).
