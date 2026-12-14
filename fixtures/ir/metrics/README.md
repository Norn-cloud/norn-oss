# ERPNext BI definitions

`ontology.json` is a self-contained BI projection of the checked-in
`registry/packs/erpnext-norn-core` SalesInvoiceItem, SalesInvoice and Customer
contracts. The invoice `items` cardinality, customer role, posting date, document
status and currency registry reference come from that pack. The item projection
adds a required forward `parent_sales_invoice` role; it does not derive minimum
cardinality from the source inverse. Invoice `items` retains its source maximum
cardinality without declaring a conflicting inverse role. It deliberately omits unrelated source members and dependencies.

The small source pack does not yet discover net_amount, conversion_rate, store
or region. This fixture explicitly adds those BI projection fields/relations;
it does not claim that the production pack currently imports them. customer_key
is the projected Customer document identity on an invoice, not its display name.
Conversion rates are supplied source-to-SAR facts, not looked up by these definitions.

The hosted analytics tests use the net sales definition and the sales question
to group invoice items by store and day.

The monetary `net_amount` and `rate` decimal types explicitly declare their
parent invoice `currencySource`. The fixtures do not infer monetary semantics
from descriptions or claim the source importer already emits this association.

See [OSI provenance](osi/README.md) for schema and licensing details.
