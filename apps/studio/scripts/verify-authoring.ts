import { verifyOntology } from "./verify-ontology.ts"
import { checkTemplateLimits } from "./check-template-limits.ts"
import { checkStudioAuthoring } from "./check-studio-authoring.ts"

await verifyOntology()
await import("./check-counterexample.ts")
await checkTemplateLimits(true)
await import("./check-scenario.ts")
await import("./check-studio-policy.ts")
await checkStudioAuthoring()
await checkStudioAuthoring(true)
