# Limits

What this model does not check.

**Size**
- An invoice or order has up to 95 lines, an invoice up to 5 tax groups.
- Money has two decimals, not three.
- An exchange rate goes up to 10,000.
- The compiled model almost fills the 8 MiB one change may have.

**Time**
- Hours entered are not compared with start and end, nor leave days with their dates.
- The dates of a period are not compared with its start and end time.
- Enter hours in order.

**Orders and prices**
- Ordering does not check stock, prices, a credit limit or whether the item exists.
- Cancelling does not check a promotion again or give its use back.
- A returned item stays counted as billed on its order.
- Undoing a delivery does not look at its invoice.
- Unpack goods before you take them back.
- The cost of a count can be off in the sixth decimal.

**Money**
- A payment cannot settle an invoice in another currency.
- A credit only closes an invoice on the same account. Before the first ledger account this is not checked.
- One credit note covers one tax rate, and for a return one billed line. A price credit is checked against its tax rate, not each line or gift card.

**People and roles**
- The only role is `owner`.
- A cashier needs the right to release the expected cash. It covers every action, so a cashier can learn it.
- Wage payments and payouts show the net pay. Protect them before you add narrower roles.
- Wages of a whole run are not paid through a sister company that keeps books here.
- A payroll period can be reopened while it has approved pay runs.
- Dropping a slip can leave the other slips of that month a cent off. The next slip corrects it.
- One slip of a run paid as a whole cannot be taken back alone.

**Making things**
- A finished production cannot be undone.
- Goods cannot come out heavier than what went in.

**Sales between your own companies**
- A bill between them is settled when paid. The receipt is paired with it by hand.
- A booking rule for the use of such a payment can follow the account of the invoice, not the bank account.
