import { Norn } from "@norn/authoring/v2"
import { UI } from "@norn/exact-studio/screens"
import { CashAccount } from "../src/cash-desk.norn.ts"

export default Norn.page({
  id: "cash-count",
  title: "Cash count",
  source: CashAccount,
  accent: "emerald",
  view: [
    UI.workQueue(12),
    UI.interaction("treasury.register_account", "setup", "queue"),
    UI.interaction("treasury.open_shift", "record", "record"),
    UI.interaction("treasury.submit_count", "record", "record"),
    UI.interaction("treasury.reconcile_count", "record", "record"),
    UI.interaction("treasury.close_shift", "record", "record"),
  ],
})
