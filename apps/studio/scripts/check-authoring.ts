import { checkHygiene } from "./check-hygiene.ts"
import { checkUiCoverage } from "./coverage-admission.ts"
import { checkUiLint } from "./check-ui-lint.ts"
import { checkTemplateLimits } from "./check-template-limits.ts"

checkHygiene()
await import("./check-studio-schema.ts")
await import("./check-flow-graph.ts")
await import("./check-template-flow.ts")
await checkTemplateLimits()
await import("./check-layout-preview.ts")
await import("./check-record-blocks.ts")
await import("./check-studio-views.ts")
await import("./check-studio-surfaces.ts")
await import("./check-studio-ui.ts")
if (process.exitCode) process.exit(process.exitCode)
await import("./check-studio-transfer.ts")
await import("./check-studio-feeds.ts")
await import("./check-studio-intent.ts")
await import("./check-studio-access.ts")
await import("./check-studio-duty-grid.ts")
await import("./check-studio-decisions.ts")
await import("./check-studio-groups.ts")
await import("./check-studio-findings.ts")
await import("./check-studio-impact.ts")
await import("./check-studio-rebase.ts")
await import("./check-pipeline.ts")
checkUiLint()
await checkUiCoverage()
