# Business

One model for how a business runs. It has no separate CRM, ERP, HR or finance parts: an order, its goods, its invoice, its money and its bookkeeping are linked records.

Copy it, change it, and take later versions when you want them. It follows the record coverage and error rules of Mantle, uses UBL ideas for invoices, and anchors every record to the core and canon interfaces.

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
| `labels`, `labels-fields` | English and Arabic names. The Arabic still needs a native review |

Costs, pay, contact details and blind counts are private values. The books are the exception: a cost or a pay total that someone states for posting is open to everyone who can read the books.

`coverage.json` lists every Mantle record type and where it went. `edge-cases.json` lists every Mantle error rule and what stops it here. Both also name what is still missing.

Rename things in your own `tenant` lexicon, not in the model. Add your own fields to a record with an object type extension, not a copy of the record.

Country rules for tax, pay and insurance belong in a country pack. Bank files, card providers and carriers belong in connectors.

```sh
norn check
norn test --source . tests/*.scenario.json
```
