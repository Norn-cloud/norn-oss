import itemizedDocument from "../../../registry/packs/canon/artifacts/canon.ItemizedDocument.interface.json"
import lineItem from "../../../registry/packs/canon/artifacts/canon.LineItem.interface.json"
import settlement from "../../../registry/packs/canon/artifacts/canon.Settlement.interface.json"
import stockValuation from "../../../registry/packs/canon/artifacts/canon.StockValuation.interface.json"
import activity from "../../../registry/packs/data/artifacts/data.Activity.interface.json"
import dataset from "../../../registry/packs/data/artifacts/data.Dataset.interface.json"
import qualityFinding from "../../../registry/packs/data/artifacts/data.QualityFinding.interface.json"
import agent from "../../../registry/packs/rea/artifacts/core.Agent.interface.json"
import commitment from "../../../registry/packs/rea/artifacts/core.Commitment.interface.json"
import economicEvent from "../../../registry/packs/rea/artifacts/core.EconomicEvent.interface.json"
import hold from "../../../registry/packs/rea/artifacts/core.Hold.interface.json"
import resource from "../../../registry/packs/rea/artifacts/core.Resource.interface.json"

type Property = { id: string; type: { kind: string; values?: { value: string }[] } }
const known = new Map([activity, agent, commitment, dataset, economicEvent, hold, itemizedDocument, lineItem, qualityFinding, resource, settlement, stockValuation].map(({ payload }) => {
  const properties: Property[] = payload.interface.properties
  return [payload.interface.name, new Map(properties.flatMap(({ id, type }) => type.values ? [[id, type.values.map(item => item.value)] as const] : []))] as const
}))

export function foundationValues(kinds: readonly string[], field: string): string[] {
  for (const kind of kinds) {
    const values = known.get(kind)?.get(field)
    if (values) return values
  }
  return []
}
