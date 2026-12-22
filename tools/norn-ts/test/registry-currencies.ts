import registry from "../../../registry/core/artifacts/std.value_types.entity.json" with { type: "json" }
import { writeFileSync } from "../src/file-system.ts"

const domain = registry.payload.propertyTypes.find(field => field.name === "iso4217.currency_code")?.type.values
export const registryCurrencies = (domain ?? []).map(entry => entry.value)

if (import.meta.main) {
  const values = JSON.stringify(registryCurrencies.join(" "))
  writeFileSync(new URL("../src/client/currencies.ts", import.meta.url), 'export const currencies: ReadonlySet<string> = new Set(' + values + '.split(" "))\n')
}
