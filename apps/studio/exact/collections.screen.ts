import { screen, row, note, orders, review } from "./screens.ts"

export default screen("collections", "Collections", "norn",
  row("due", "unpaid"),
  note("Start with open orders and check receipts before following up."),
  orders("open"),
  review(),
)
