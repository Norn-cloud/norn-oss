# Limits

What this model does not check. Know these before you rely on it.

**Size**
- An invoice or order has up to 95 lines, an invoice up to 5 tax groups.
- Money has two decimals. Currencies with three are not supported.
- An exchange rate goes up to 10,000.

**Time**
- The engine cannot subtract two times. So the hours entered are not compared with start and end, and leave days are not compared with their dates.
- The dates of a period are not compared with its start and end time.
- Hours are entered in order. A refused entry is corrected inside its own time.

**Orders and prices**
- Ordering does not check stock, the price list, a credit limit or whether the item exists. Delivery does check stock and item.
- Cancelling a line does not check the minimum of a promotion again, and cancelling an order does not give the use back.
- A returned item stays counted as billed on its order.
- Undoing a delivery does not look at its invoice.

**Money**
- A payment and an invoice in different currencies cannot be settled with each other.
- A credit cannot move between two receivable accounts in the books.
- One credit note covers one return and one billed line.

**People and roles**
- There is one role, `owner`. Narrower roles are yours to add.
- A cashier who may take money can learn that the till holds less than a payout. Do not give cashiers the right to release the expected cash for anything else.
- A payroll period can be reopened while it has approved pay runs.

**Sales between your own companies**
- Both sides keep books. Payments between them are paired before they settle an invoice.
