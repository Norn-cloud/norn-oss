import { screen, row, orders, chart, heading, review, cashDesk, custom, override } from "./screens.ts"

export default screen("cash-desk", "Cash desk", override("indigo", "The sample till page keeps the color it had before departures were declared"),
  custom(cashDesk(), "Sample till page, kept until it is compared with the generated cash count"),
  row("received", "due", "unpaid"),
  chart(),
  heading("Waiting for payment"),
  orders("open"),
  review(),
)
