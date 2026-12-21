import type { Classification, CatalogEntry } from "./catalog"

declare module "@norn/authoring/v2" {
  interface ObjectBindings {
    readonly "catalog.Classification": typeof Classification
    readonly "catalog.CatalogEntry": typeof CatalogEntry
  }
}
