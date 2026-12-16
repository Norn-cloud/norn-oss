import { screen, row, orders, chart, heading, review, cashDesk } from "./screens.ts"

export default screen("cash-desk", "Cash desk", "indigo",
  cashDesk(),
  row("received", "due", "unpaid"),
  chart(),
  heading("Waiting for payment"),
  orders("open"),
  review(),
)
