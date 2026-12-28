import { checkStudioMigration } from "./check-studio-migration.ts"
import { checkCompanyOntology } from "./check-company-ontology.ts"
import { checkStudioProjections } from "./check-studio-projections.ts"
import { checkStudioFinanceDuties } from "./check-studio-finance-duties.ts"
import { checkStudioViewPages } from "./check-studio-view-pages.ts"
import { verifyStudioPacks } from "./check-studio-packs.ts"

export async function verifyOntology(project?: string) {
  await checkStudioMigration()
  await checkCompanyOntology()
  await checkStudioProjections()
  await checkStudioFinanceDuties()
  await checkStudioViewPages()
  await import("./check-work-package.ts")
  await verifyStudioPacks(project)
}

if (import.meta.main) await verifyOntology(process.argv[2])
