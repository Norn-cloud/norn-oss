import { Norn } from "@norn/authoring/v2"
import { Order } from "./purchasing.norn.ts"
import { UI } from "./screens.ts"

export default Norn.page({
  id: "receivables",
  title: "Receivables",
  source: Order,
  accent: "norn",
  view: [
    UI.metrics("received", "due", "unpaid"),
    UI.chart(),
    UI.orders("open"),
    UI.review(),
  ],
})
