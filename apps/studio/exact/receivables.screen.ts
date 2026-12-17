import { screen, row, orders, chart, review } from "./screens.ts"

export default screen("receivables", "Receivables", "norn",
  row("received", "due", "unpaid"),
  chart(),
  orders("open"),
  review(),
)
