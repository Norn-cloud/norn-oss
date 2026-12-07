# Business commerce

This pack composes the Norn resource, commitment, economic event, reversible event, and governance approval contracts. It reuses the business party, facility, and agreement definitions and the standard ISO 4217 currency type.

| Object | Governed operations |
| --- | --- |
| `commerce.Product` | Register a catalog item as a good, service, bundle, or raw material. Store the merchandising or collection term code in `taxonomy_code` for lookup in `core.TaxonomyTerm` within the catalog's scheme. |
| `commerce.Asset` | Receive a serialized item or inventory lot, reserve and release stock, retire an available asset, and change customer custody through a delivered handover. The asset retains its owner and the designated receiving custodian. |
| `commerce.Order` | Create sales, purchase, service, and return commitments. Promise an order after independent approval. The prepaid path validates the active agreement and links it in the same commit that opens the order. Fulfilment and cancellation close both the inherited commitment and the commercial phase atomically. |
| `commerce.OrderLine` | Add a line to a requested order, promise it on an approved order, and fulfil it against a delivered shipment with a matching product, unit, and quantity. |
| `commerce.Shipment` | Prepare a standalone movement or link it to a promised order at creation. Dispatch and deliver movements, including supplier returns and production consumption or output. Production events retain the asset's unit. Delivering production consumption requires sufficient stock and deducts that quantity in the same commit. Production consumption is final. Customer handovers change the asset's custody state atomically with delivery. A shipment reversal posts a separate linked event with the parties swapped and closes the original. |
| `commerce.CommitmentApproval` | Request approval for an order, return, prepayment, liquidity, replenishment, or repair quote. The runtime binds the requester and the decision-maker to their authenticated principals and requires a different principal to approve or reject. |

The commitment and event quantity uses its physical unit. Commercial prices carry a separate currency so the inherited quantity has one measure. The fulfilment actions match a complete quantity to one delivered shipment. Customer custody is returned by a new handover in the opposite direction.

`commerce_operator` registers products, manages commitments and requests approval. `commerce_approver` approves or rejects. `warehouse_operator` manages assets and shipments. An `auditor` can read all six object types. A plain `member` can read the product catalog. Action slices and direct reads have organization and environment scope.

The scenario checks caller independence, custody state, prepayment, order fulfilment, supplier-return reversal, and role-based reads and writes.

## Verification

See the [registry verification commands](../../README.md#verify-the-business-packs).
