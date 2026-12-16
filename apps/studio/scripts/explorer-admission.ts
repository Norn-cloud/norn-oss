import { isDeepStrictEqual } from "node:util"
import { admitDefinition } from "./screen-admission.ts"
import { explorerDefaults, type ExplorerConfig } from "../exact/ontology.ts"

export function admitExplorer(dir: string, facts: ExplorerConfig = explorerDefaults) {
  const result = admitDefinition(dir,"explorer","studio","configure_explorer","Explorer",facts)
  if (!isDeepStrictEqual(result.facts,facts)) throw Error("Explorer configuration changed during admission")
  return {...result, projection:result.facts}
}
