#!/usr/bin/env bun
/** Build the checked-in company-commerce v0 pack from pinned projections. */
import { join, relative, resolve } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentProcess,
  readFileText,
  repoRootFromScript,
  runMain,
  sha256File,
  writeFileText,
} from "../../../scripts/ci/lib/runtime.ts"

const ROOT = repoRootFromScript(import.meta.dir, 3)
const PACK_DIR = join(ROOT, "verification/ontology/packs/company-commerce-v0")
const TAXONOMY_VERSION = "toy-1"
const SCHEMA_VERSION = "30.0"
const RETRIEVED_DATE = "2026-08-25"
const REVIEWED_AT = "2026-08-25T00:00:00Z"
const SCHEMA_JSONLD_SHA256 = "4467fa19edcb1d7fb3c46c0adf3591b7f870c4a60b7838bdb61694fd02864cf6"

type JsonRecord = Record<string, unknown>

function isRecord(value: unknown): value is JsonRecord {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function loadJsonObject(path: string): Effect.Effect<JsonRecord, AppError> {
  return Effect.gen(function* () {
    const text = yield* readFileText(path)
    const parsed = yield* Effect.try({
      try: () => JSON.parse(text) as unknown,
      catch: cause => new ScriptError({ message: `${path}: invalid JSON: ${String(cause)}` }),
    })
    if (!isRecord(parsed)) {
      return yield* Effect.fail(new ScriptError({ message: `${path}: expected an object` }))
    }
    return parsed
  })
}

function taxonomyNumericId(iri: string): string {
  const parts = iri.split("/")
  return parts[parts.length - 1] ?? iri
}

function field(
  fieldId: string,
  valueType: string,
  minCount: number,
  maxCount: number,
  targetTermId?: string,
): JsonRecord {
  const value: JsonRecord = {
    fieldId,
    valueType,
    minCount,
    maxCount,
  }
  if (targetTermId !== undefined) {
    value.targetTermId = targetTermId
  }
  return value
}

function shape(shapeId: string, termId: string, fields: readonly JsonRecord[]): JsonRecord {
  return { shapeId, termId, closed: true, fields }
}

function mapping(
  mappingId: string,
  termId: string,
  sourceId: string,
  externalIri: string,
  relation: string,
  justification: string,
  confidence: number,
  supersededBy?: string,
): JsonRecord {
  const value: JsonRecord = {
    mappingId,
    termId,
    sourceId,
    externalIri,
    relation,
    justification,
    evidenceRefs: [externalIri],
    confidenceBasisPoints: confidence,
    reviewedBy: "unreviewed",
    reviewedAt: REVIEWED_AT,
  }
  if (supersededBy !== undefined) {
    value.supersededByMappingId = supersededBy
  }
  return value
}

function buildSources(): Effect.Effect<readonly JsonRecord[], AppError> {
  return Effect.gen(function* () {
    const categoriesPath = join(ROOT, "verification/ontology/fixtures/toy-taxonomy/categories.json")
    const attributesPath = join(ROOT, "verification/ontology/fixtures/toy-taxonomy/attributes.json")
    const valuesPath = join(ROOT, "verification/ontology/fixtures/toy-taxonomy/attribute_values.json")
    const categoryProjection = join(PACK_DIR, `shopify-categories.${TAXONOMY_VERSION}.json`)
    const attributeProjection = join(PACK_DIR, `shopify-attributes.${TAXONOMY_VERSION}.json`)
    const categoriesSha = yield* sha256File(categoriesPath)
    const attributesSha = yield* sha256File(attributesPath)
    const valuesSha = yield* sha256File(valuesPath)
    const catProjSha = yield* sha256File(categoryProjection)
    const attrProjSha = yield* sha256File(attributeProjection)
    return [
      {
        sourceId: "source.schema-org",
        releaseId: SCHEMA_VERSION,
        releasedAt: "2026-03-19",
        retrievedAt: "2026-10-31",
        canonicalUrl: "https://schema.org/version/30.0/",
        license: "CC-BY-SA-3.0",
        redistribution: "reference_only",
        importMode: "map_only",
        files: [
          {
            path: "https://raw.githubusercontent.com/schemaorg/schemaorg/420231f6bfac8372fc564abb121fae57ccb36a0c/data/releases/30.0/schemaorg-current-https.jsonld",
            sha256: SCHEMA_JSONLD_SHA256,
          },
        ],
      },
      {
        sourceId: "source.norn-synthetic-taxonomy",
        releaseId: `${TAXONOMY_VERSION}@${categoriesSha}`,
        releasedAt: RETRIEVED_DATE,
        retrievedAt: RETRIEVED_DATE,
        canonicalUrl: "https://example.invalid/norn/toy-taxonomy/1/",
        license: "Apache-2.0",
        redistribution: "vendored",
        importMode: "import",
        importer: { name: "norn.ontology.company-commerce-builder", version: "0.1.0" },
        files: [
          { path: relative(ROOT, categoriesPath), sha256: categoriesSha },
          { path: relative(ROOT, attributesPath), sha256: attributesSha },
          { path: relative(ROOT, valuesPath), sha256: valuesSha },
          { path: relative(ROOT, categoryProjection), sha256: catProjSha },
          { path: relative(ROOT, attributeProjection), sha256: attrProjSha },
        ],
      },
    ]
  })
}

function buildTerms(): readonly JsonRecord[] {
  const terms: readonly (readonly [string, string, string, string, string | undefined])[] = [
    ["norn.company.party", "Party", "A person or organization represented in the operating model.", "class", undefined],
    ["norn.company.legal-entity", "Legal Entity", "A party recognized as a legal entity in a declared jurisdiction.", "class", "norn.company.party"],
    ["norn.company.organization", "Organization", "An organization participating in a commerce operating model.", "class", "norn.company.party"],
    ["norn.company.person", "Person", "A person participating in a commerce operating model.", "class", "norn.company.party"],
    ["norn.company.postal-address", "Postal Address", "A mailing address associated with a party or order.", "value_object", undefined],
    ["norn.commerce.product", "Product", "A commercial product concept independent of a sellable offer.", "class", undefined],
    ["norn.commerce.product-variant", "Product Variant", "A particular variation of a product that can carry identifiers and categories.", "class", "norn.commerce.product"],
    ["norn.commerce.offer", "Offer", "A sellable offer for a product with price and availability context.", "class", undefined],
    ["norn.commerce.order", "Order", "A commerce order containing one or more order items.", "class", undefined],
    ["norn.commerce.order-item", "Order Item", "A line item in an order that identifies a product and quantity.", "class", undefined],
    ["norn.logistics.trade-item", "Trade Item", "A product or service unit identified for trade and logistics handling.", "class", undefined],
    ["norn.taxonomy.category", "Category", "A Norn-owned classification concept that may map to external taxonomies.", "concept_scheme_root", undefined],
    ["norn.identity.external-identifier", "External Identifier", "A scoped identifier or additional-property value issued under an external scheme.", "value_object", undefined],
    ["norn.evidence.provenance-record", "Provenance Record", "Evidence describing the source and observation context of a semantic claim.", "value_object", undefined],
  ]
  return terms.map(([termId, label, definition, termKind, parent]) => {
    const item: JsonRecord = {
      termId,
      label,
      definition,
      termKind,
      status: "active",
      semanticAuthority: "semantic_only",
    }
    if (parent !== undefined) {
      item.parentTermId = parent
    }
    return item
  })
}

function buildMappings(categories: JsonRecord, attributes: JsonRecord): readonly JsonRecord[] {
  const schema = "https://schema.org/"
  const shopify = "https://example.invalid/norn/toy-taxonomy/1/"
  const result: JsonRecord[] = [
    mapping("mapping.organization.schema", "norn.company.organization", "source.schema-org", `${schema}Organization`, "close_match", "Schema.org Organization supplies the v0 interoperability class while Norn retains its own party hierarchy.", 9000),
    mapping("mapping.person.schema", "norn.company.person", "source.schema-org", `${schema}Person`, "close_match", "Schema.org Person supplies the v0 interoperability class while Norn retains its own party hierarchy.", 9000),
    mapping("mapping.postal-address.schema", "norn.company.postal-address", "source.schema-org", `${schema}PostalAddress`, "close_match", "Schema.org PostalAddress supplies mailing-address interoperability without granting operational authority.", 9000),
    mapping("mapping.product.schema", "norn.commerce.product", "source.schema-org", `${schema}Product`, "close_match", "Schema.org Product overlaps the Norn product concept; Norn owns the closed import shape and lifecycle.", 9000),
    mapping("mapping.offer.schema", "norn.commerce.offer", "source.schema-org", `${schema}Offer`, "close_match", "Schema.org Offer supplies price and availability interoperability for a Norn offer.", 9000),
    mapping("mapping.order.schema", "norn.commerce.order", "source.schema-org", `${schema}Order`, "close_match", "Schema.org Order supplies order-document interoperability while Norn owns order transitions.", 9000),
    mapping("mapping.order-item.schema", "norn.commerce.order-item", "source.schema-org", `${schema}OrderItem`, "close_match", "Schema.org OrderItem supplies line-item interoperability while Norn owns order membership rules.", 9000),
    mapping("mapping.external-identifier.schema-property-value", "norn.identity.external-identifier", "source.schema-org", `${schema}PropertyValue`, "related_match", "Schema.org PropertyValue carries named values; Norn constrains the same carrier for identifiers and taxonomy properties.", 8000),
    mapping("mapping.category.shopify-root", "norn.taxonomy.category", "source.norn-synthetic-taxonomy", `${shopify}?categoryId=sg`, "related_match", "The prior Shopify root mapping is retained as a direct superseded record for the same Norn category scheme.", 7000, "mapping.category.shopify-apparel-root"),
    mapping("mapping.category.shopify-apparel-root", "norn.taxonomy.category", "source.norn-synthetic-taxonomy", `${shopify}?categoryId=aa`, "related_match", "Apparel & Accessories is the v0 category root used by the commerce registry projection.", 7000),
  ]
  const catList = Array.isArray(categories.categories) ? categories.categories : []
  for (const cat of catList) {
    if (!isRecord(cat) || cat.level !== 0) continue
    const rootId = taxonomyNumericId(String(cat.id ?? ""))
    if (rootId === "aa" || rootId === "sg") continue
    result.push(
      mapping(
        `mapping.category.shopify.${rootId}-root`,
        "norn.taxonomy.category",
        "source.norn-synthetic-taxonomy",
        `${shopify}?categoryId=${rootId}`,
        "related_match",
        `Shopify ${String(cat.fullPath ?? "")} is registered as an external category root; Norn retains category identity.`,
        7000,
      ),
    )
  }
  const attrList = Array.isArray(attributes.attributes) ? attributes.attributes : []
  for (const attr of attrList) {
    if (!isRecord(attr)) continue
    const attrId = taxonomyNumericId(String(attr.id ?? ""))
    result.push(
      mapping(
        `mapping.attribute.shopify.${String(attr.handle ?? "")}`,
        "norn.identity.external-identifier",
        "source.norn-synthetic-taxonomy",
        `${shopify}?attributeId=${attrId}`,
        "related_match",
        `Shopify attribute ${String(attr.name ?? "")} maps to the Norn additionalProperty carrier; values remain source-scoped.`,
        7000,
      ),
    )
  }
  return result
}

function buildShapes(): readonly JsonRecord[] {
  return [
    shape("shape.company.party", "norn.company.party", [
      field("displayName", "string", 1, 1),
      field("externalIdentifiers", "external_identifier", 0, 100),
    ]),
    shape("shape.company.legal-entity", "norn.company.legal-entity", [
      field("displayName", "string", 1, 1),
      field("legalName", "string", 1, 1),
      field("jurisdictionCode", "string", 1, 1),
      field("externalIdentifiers", "external_identifier", 0, 100),
    ]),
    shape("shape.company.organization", "norn.company.organization", [
      field("displayName", "string", 1, 1),
      field("legalName", "string", 0, 1),
      field("address", "term_ref", 0, 1, "norn.company.postal-address"),
      field("email", "string", 0, 1),
      field("telephone", "string", 0, 1),
      field("externalIdentifiers", "external_identifier", 0, 100),
    ]),
    shape("shape.company.person", "norn.company.person", [
      field("displayName", "string", 1, 1),
      field("givenName", "string", 0, 1),
      field("familyName", "string", 0, 1),
      field("email", "string", 0, 1),
      field("telephone", "string", 0, 1),
      field("address", "term_ref", 0, 1, "norn.company.postal-address"),
      field("externalIdentifiers", "external_identifier", 0, 100),
    ]),
    shape("shape.company.postal-address", "norn.company.postal-address", [
      field("streetAddress", "string", 0, 1),
      field("addressLocality", "string", 1, 1),
      field("addressRegion", "string", 0, 1),
      field("postalCode", "string", 1, 1),
      field("addressCountry", "string", 1, 1),
    ]),
    shape("shape.commerce.product", "norn.commerce.product", [
      field("name", "string", 1, 1),
      field("description", "string", 0, 1),
      field("sku", "string", 0, 1),
      field("externalIdentifiers", "external_identifier", 0, 100),
      field("category", "category_ref", 0, 100),
      field("categories", "category_ref", 0, 100),
      field("additionalProperty", "external_identifier", 0, 100),
      field("offers", "term_ref", 0, 100, "norn.commerce.offer"),
      field("measurementUnit", "term_ref", 0, 1, "norn.measure.unit"),
    ]),
    shape("shape.commerce.product-variant", "norn.commerce.product-variant", [
      field("name", "string", 1, 1),
      field("parentProduct", "term_ref", 1, 1, "norn.commerce.product"),
      field("sku", "string", 0, 1),
      field("externalIdentifiers", "external_identifier", 0, 100),
      field("category", "category_ref", 0, 100),
      field("categories", "category_ref", 0, 100),
      field("additionalProperty", "external_identifier", 0, 100),
    ]),
    shape("shape.commerce.offer", "norn.commerce.offer", [
      field("itemOffered", "term_ref", 1, 1, "norn.commerce.product"),
      field("price", "decimal", 1, 1),
      field("priceCurrency", "string", 1, 1),
      field("availability", "string", 0, 1),
      field("seller", "term_ref", 0, 1, "norn.company.party"),
      field("additionalProperty", "external_identifier", 0, 100),
    ]),
    shape("shape.commerce.order", "norn.commerce.order", [
      field("orderNumber", "string", 1, 1),
      field("orderDate", "date_time", 1, 1),
      field("orderStatus", "string", 1, 1),
      field("customer", "term_ref", 0, 1, "norn.company.party"),
      field("merchant", "term_ref", 0, 1, "norn.company.party"),
      field("acceptedOffer", "term_ref", 0, 1, "norn.commerce.offer"),
      field("billingAddress", "term_ref", 0, 1, "norn.company.postal-address"),
      field("shippingAddress", "term_ref", 0, 1, "norn.company.postal-address"),
      field("lineItems", "term_ref", 1, 100, "norn.commerce.order-item"),
    ]),
    shape("shape.commerce.order-item", "norn.commerce.order-item", [
      field("orderItemNumber", "string", 0, 1),
      field("orderItemStatus", "string", 0, 1),
      field("orderedProduct", "term_ref", 1, 1, "norn.commerce.product"),
      field("orderQuantity", "decimal", 1, 1),
      field("additionalProperty", "external_identifier", 0, 100),
    ]),
    shape("shape.logistics.trade-item", "norn.logistics.trade-item", [
      field("variantRef", "term_ref", 1, 1, "norn.commerce.product-variant"),
      field("packagingLevel", "string", 1, 1),
      field("externalIdentifiers", "external_identifier", 1, 100),
    ]),
    shape("shape.taxonomy.category", "norn.taxonomy.category", [
      field("code", "string", 1, 1),
      field("label", "string", 1, 1),
      field("parentCategory", "category_ref", 0, 1),
    ]),
    shape("shape.identity.external-identifier", "norn.identity.external-identifier", [
      field("scheme", "string", 1, 1),
      field("value", "string", 1, 1),
      field("issuer", "string", 0, 1),
    ]),
    shape("shape.evidence.provenance-record", "norn.evidence.provenance-record", [
      field("sourceRef", "string", 1, 1),
      field("observedAt", "date_time", 1, 1),
      field("evidenceRefs", "iri", 1, 100),
    ]),
  ]
}

export function buildPack(): Effect.Effect<JsonRecord, AppError> {
  return Effect.gen(function* () {
    const categories = yield* loadJsonObject(join(PACK_DIR, `shopify-categories.${TAXONOMY_VERSION}.json`))
    const attributes = yield* loadJsonObject(join(PACK_DIR, `shopify-attributes.${TAXONOMY_VERSION}.json`))
    const sources = yield* buildSources()
    return {
      irVersion: "0.1",
      artifactId: "norn.ontology-pack.company-commerce",
      kind: "business_pack",
      namespace: "norn.ontology",
      name: "Company Commerce Ontology v0",
      version: "0.1.0",
      lifecycle: "proposed",
      scope: {},
      dependencies: [],
      provenance: {
        source: "system",
        sourcePath: "verification/ontology/packs/company-commerce-v0/pack.json",
        createdAt: `${RETRIEVED_DATE}T00:00:00Z`,
      },
      payload: {
        packId: "norn.ontology-pack.company-commerce",
        packVersion: "0.1",
        packKind: "ontology",
        sources,
        terms: buildTerms(),
        mappings: buildMappings(categories, attributes),
        shapes: buildShapes(),
      },
    }
  })
}

const main = Effect.gen(function* () {
  const args = currentProcess().argv.slice(2)
  let outputPath = join(PACK_DIR, "pack.json")
  for (let i = 0; i < args.length; i++) {
    const arg = args[i]
    if (arg === "--output") {
      const next = args[++i]
      if (!next) return yield* Effect.fail(new ScriptError({ message: "--output requires a value", exitCode: 2 }))
      outputPath = resolve(next)
    } else if (arg?.startsWith("--output=")) {
      outputPath = resolve(arg.slice("--output=".length))
    } else {
      return yield* Effect.fail(new ScriptError({ message: `unexpected argument: ${arg}`, exitCode: 2 }))
    }
  }
  const pack = yield* buildPack()
  yield* writeFileText(outputPath, `${JSON.stringify(pack, null, 2)}\n`)
})

if (import.meta.main) {
  await Effect.runPromise(runMain(main))
}
