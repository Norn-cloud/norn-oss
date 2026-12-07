# Business accounting

This pack models a general ledger, invoice claims, payment events, and tax rules using the REA, time, and governance foundations. It uses `directory.Party` and the standard ISO 4217 currency type.

| Object | Governed operations |
| --- | --- |
| `accounting.Account` | Open a monetary ledger account for an owner and custodian using a configured currency. |
| `accounting.FiscalPeriod` | Open a half-open fiscal period, soft-close it, reopen it, or close it. |
| `accounting.JournalEntry` and `accounting.LedgerLine` | Prepare an entry in an open period, stage signed ledger pairs, and post it with an independent controller. Prepare a linked reversal and mirror each original pair once before posting it. |
| `accounting.Invoice` | Prepare a sale, purchase, intercompany recharge, or credit note. An independent controller approves and issues the claim, then settles it after full allocation. An unallocated claim may be voided. |
| `accounting.Payment` and `accounting.PaymentAllocation` | Record, independently approve, and settle a payment. Apply available payment capacity to a claim in the same currency with matching parties. Release an allocation before final claim settlement. |
| `accounting.CreditApplication` | Apply an issued credit note directly to an open invoice with reciprocal creditor and debtor roles and the same currency. Record the application and reduce both remaining balances in the same commit. |
| `accounting.TaxRule` | Register a tax norm with an authority, category, basis-point rate, and intercompany applicability. |

Debits are positive and credits are negative, with six decimal places of precision. Each staging action commits the debit, credit, and their links together. The inherited `core.ValuedEvent.effects_balance.law` validates the linked effects at runtime, and the inherited currency law validates each line. The recorded preparer can open the next pair to add more lines to a draft. Posting a complete reversal changes the original to `reversed` in the same transaction. The original signed lines remain available for audit.

Credit notes for cash refunds and direct offsets use the original commercial parties in opposite roles. An invoice stays partially settled while allocations are applied and returns to issued if its last allocation is released. Explicit settlement closes the claim. A scoped aggregate over applied allocations enforces payment capacity across invoices and refuses writes if the 500-row read bound is exceeded. Owner draws require a separate preparer and approver and are ineligible for invoice allocation.

Accountants prepare journal entries and invoices, record payments, apply credit notes, and apply or release payment allocations. Finance controllers manage the chart, periods, and tax rules, post journals, issue invoices, and approve or settle payments. Approval and posting compare the caller with the recorded preparer even when a caller holds both roles. Auditors may read accounting records and have zero write grants. Plain members receive no accounting read grants. Every accounting grant is scoped to the organization and environment.

The default posting policy is declared as a proposed JSON setting. The governed actions enforce the open-period and independent-poster requirements.

The scenario exercises the inherited REA balance law using a debit and credit whose sum is nonzero.

## Verification

See the [registry verification commands](../../README.md#verify-the-business-packs).
