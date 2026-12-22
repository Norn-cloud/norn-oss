import { Norn } from "@norn/authoring/v2"
import { UI } from "@norn/exact-studio/screens"
import { Receivable } from "../src/receivables.norn.ts"

export default Norn.page({
  id: "receivables",
  title: "Receivables",
  source: Receivable,
  accent: UI.override("indigo", "Receivables keep their own colour so people can tell them from till work"),
  view: UI.custom([
    UI.workQueue(12),
    UI.interaction("receivables.open_receivable", "import", "queue"),
    UI.interaction("receivables.record_report", "import", "queue"),
    UI.interaction("receivables.record_credit", "import", "queue"),
    UI.interaction("receivables.correct_credit", "import", "queue"),
    UI.interaction("receivables.request_evidence", "record", "record"),
    UI.interaction("receivables.resolve_evidence_request", "record", "record"),
    UI.interaction("receivables.choose_credit", "record", "record"),
    UI.interaction("receivables.propose_allocation", "record", "record"),
    UI.interaction("receivables.decide_allocation", "record", "record"),
    UI.interaction("receivables.apply_allocation", "record", "record"),
  ], "Kept until the generated page covers imports, matching and one shared history"),
})
