# Limits

What this model does not check.

**Size**
- An invoice or order has up to 95 lines, an invoice up to 5 tax groups.
- Money has two decimals. Currencies with three are not supported.
- An exchange rate goes up to 10,000.
- The compiled model almost fills the 8 MiB one change may have. There is little room to add to it.

**Time**
- The engine cannot subtract two times. So the hours entered are not compared with start and end, and leave days are not compared with their dates.
- The dates of a period are not compared with its start and end time.
- Hours are entered in order.

**Orders and prices**
- Ordering does not check stock, the price list, a credit limit or whether the item exists. Delivery does.
- Cancelling does not check a promotion again or give its use back.
- A returned item stays counted as billed on its order.
- Undoing a delivery does not look at its invoice.

**Money**
- A payment cannot settle an invoice in another currency.
- A credit only closes an invoice on the same account.
- Undoing a payment the bank confirmed keeps that match. The money back waits for its own bank line.
- One credit note covers one return and one billed line. A price credit is checked against the whole invoice, not each line.
- Tax left to credit is counted per invoice. With several rates one can be a few cents off.

**People and roles**
- There is one role, `owner`. Narrower roles are yours to add.
- A cashier needs the right to release the expected cash. That right covers every action, so a cashier role can learn it.
- Payments and payouts of wages show the net pay. Protect them before you add narrower roles.
- Wages of a whole run are not paid through a sister company that keeps books here.
- A payroll period can be reopened while it has approved pay runs.
- One wrong slip in a run that was paid as a whole cannot be taken back alone.

**Making things**
- A finished production cannot be undone.
- Goods cannot come out heavier than what went in.

**Sales between your own companies**
- A bill between them is settled when paid. The receipt is paired with it by hand.
