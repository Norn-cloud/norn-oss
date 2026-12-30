# Business

One model for how a business runs, without separate CRM, ERP, HR or finance parts. An order, its goods, invoice, money and bookkeeping are linked records.

Copy and change it. It follows Mantle's records and error rules, uses UBL ideas for invoices, and anchors every record to the core and canon interfaces.

| File | Holds |
| --- | --- |
| `parties` | people, companies, roles, places, contacts, consent |
| `stock`, `making` | items, stock, holds, movements, counts, recipes, production |
| `orders`, `shipments`, `returns` | sales and purchases, delivery, cash on delivery, goods that come back |
| `invoices`, `cash`, `payouts`, `debts` | invoices, credit notes, tax rates, tills, payments, loans, gift cards, bank lines |
| `books` | accounts, posting rules, periods, entries, adjustments |
| `terms` | agreements, recurring bills, prices, promotions |
| `people` | employment, pay, leave, hours |
| `equipment`, `planning` | wear and upkeep, requests, work, budgets, readings |
| `access` | roles, private values, and which steps need a second person |
| `labels`, `labels-fields` | English and Arabic names. The Arabic needs a native review |

Costs, pay, contact details and the expected cash in a till are private. Stock counts show what is expected. Everyone who reads the books sees the costs and pay totals stated for posting.

`coverage.json` lists every Mantle record type, `edge-cases.json` every Mantle error rule. Both name what is still missing.

- Goods that move without an order need an approved stock slip.
- A bill or refund is settled in the same step that pays it.
- Between your own companies, use one sale order. The buyer takes in what arrived.

[LIMITS.md](LIMITS.md) says what it does not do.

Rename things in your own `tenant` lexicon, not in the model. Add fields with an object type extension, not a copy of the record.

Country rules for tax and pay belong in a country pack. Banks, card providers and carriers belong in connectors.

```sh
norn check
norn test --source . tests/*.scenario.json
```
