#!/usr/bin/env bun
/** Run the closed registry, structural, OWL, and SHACL v0 checks. */
import { join, relative } from "node:path"
import {
  type AppError,
  Effect,
  Result,
  ScriptError,
  readFileText,
  repoRootFromScript,
  runCapture,
  runMain,
  sha256File,
  statSync,
  writeFileText,
} from "../../../scripts/ci/lib/runtime.ts"

const ROOT = repoRootFromScript(import.meta.dir, 3)
const ONTOLOGY_ROOT = join(ROOT, "verification/ontology")
const PACK_DIR = join(ONTOLOGY_ROOT, "packs/company-commerce-v0")
const PACK = join(PACK_DIR, "pack.json")
const CONTRACT = join(PACK_DIR, "projection-contract.json")
const REPORT = join(PACK_DIR, "semantic-check-report.json")
const TAXONOMY_VERSION = "toy-1"

type JsonRecord = Record<string, unknown>

interface CheckResult {
  readonly name: string
  readonly status: "passed" | "failed" | "skipped"
  readonly details?: JsonRecord
}

function isRecord(value: unknown): value is JsonRecord {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function makeCheck(name: string, status: "passed" | "failed" | "skipped", details?: JsonRecord): CheckResult {
  return details ? { name, status, details } : { name, status }
}

function loadJson(path: string): Effect.Effect<JsonRecord, AppError> {
  return Effect.gen(function* () {
    const text = yield* readFileText(path)
    const value = yield* Effect.try({
      try: () => JSON.parse(text) as unknown,
      catch: cause => new ScriptError({ message: `${relative(ROOT, path)}: invalid JSON: ${String(cause)}` }),
    })
    if (!isRecord(value)) {
      return yield* Effect.fail(new ScriptError({ message: `${relative(ROOT, path)}: expected an object` }))
    }
    return value
  })
}

function fileSize(path: string): Effect.Effect<number, ScriptError> {
  return Effect.try({
    try: () => {
      const st = statSync(path)
      return st.size
    },
    catch: cause => new ScriptError({ message: `${path}: ${String(cause)}` }),
  })
}

function runClosedValidator(): Effect.Effect<CheckResult, ScriptError> {
  return Effect.gen(function* () {
    const res = yield* runCapture(["norn-gate", "check", "--no-cargo", "--only", "json-kinds"], { cwd: ROOT })
    if (res.exitCode !== 0) {
      return yield* Effect.fail(new ScriptError({ message: "norn-gate json-kinds returned a non-zero status" }))
    }
    return makeCheck("closed_registry_validator", "passed")
  })
}

function sourceVersions(pack: JsonRecord): Effect.Effect<JsonRecord, AppError> {
  return Effect.gen(function* () {
    const payload = isRecord(pack.payload) ? pack.payload : {}
    const sourcesArr = Array.isArray(payload.sources) ? payload.sources : []
    const sources = new Map<string, JsonRecord>()
    for (const s of sourcesArr) {
      if (isRecord(s) && typeof s.sourceId === "string") {
        sources.set(s.sourceId, s)
      }
    }
    const schema = sources.get("source.schema-org")
    const shopify = sources.get("source.norn-synthetic-taxonomy")
    if (!schema || !shopify) {
      return yield* Effect.fail(new ScriptError({ message: "missing expected sources in pack payload" }))
    }
    const shopifyRelease = String(shopify.releaseId ?? "").split("@", 1)[0] ?? ""
    const catPath = join(PACK_DIR, `shopify-categories.${TAXONOMY_VERSION}.json`)
    const attrPath = join(PACK_DIR, `shopify-attributes.${TAXONOMY_VERSION}.json`)
    const derived = {
      categories: { bytes: yield* fileSize(catPath), sha256: yield* sha256File(catPath) },
      attributes: { bytes: yield* fileSize(attrPath), sha256: yield* sha256File(attrPath) },
    }
    const schemaFiles = Array.isArray(schema.files) ? schema.files.filter(isRecord) : []
    const shopifyFiles = Array.isArray(shopify.files) ? shopify.files.filter(isRecord) : []
    const schemaFile = schemaFiles.find(f => String(f.path ?? "").endsWith("schemaorg-current-https.jsonld"))
    const rawCategories = shopifyFiles.find(f =>
      String(f.path ?? "").endsWith("verification/ontology/fixtures/toy-taxonomy/categories.json"),
    )
    if (!schemaFile || !rawCategories) {
      return yield* Effect.fail(new ScriptError({ message: "missing expected source files in pack payload" }))
    }
    return {
      "schema.org": {
        release: schema.releaseId,
        retrievedAt: schema.retrievedAt,
        sha256: schemaFile.sha256,
      },
      shopifyProductTaxonomy: {
        release: shopifyRelease,
        retrievedAt: shopify.retrievedAt,
        contentSha256: rawCategories.sha256,
      },
      derived,
    }
  })
}

function structuralChecks(pack: JsonRecord, contract: JsonRecord): Effect.Effect<CheckResult, ScriptError> {
  return Effect.gen(function* () {
    const payload = isRecord(pack.payload) ? pack.payload : {}
    const termsArr = Array.isArray(payload.terms) ? payload.terms.filter(isRecord) : []
    const shapesArr = Array.isArray(payload.shapes) ? payload.shapes.filter(isRecord) : []
    const mappingsArr = Array.isArray(payload.mappings) ? payload.mappings.filter(isRecord) : []
    const idArr = Array.isArray(contract.identityMappings) ? contract.identityMappings.filter(isRecord) : []

    const terms = new Map(termsArr.map(t => [String(t.termId ?? ""), t]))
    const shapes = new Map(shapesArr.map(s => [String(s.termId ?? ""), s]))
    const identity = new Map(idArr.map(i => [String(i.termId ?? ""), i]))

    const required: Readonly<Record<string, string>> = {
      "norn.commerce.product": "https://schema.org/Product",
      "norn.commerce.offer": "https://schema.org/Offer",
      "norn.commerce.order": "https://schema.org/Order",
      "norn.commerce.order-item": "https://schema.org/OrderItem",
      "norn.company.organization": "https://schema.org/Organization",
      "norn.company.person": "https://schema.org/Person",
      "norn.company.postal-address": "https://schema.org/PostalAddress",
    }
    const missingClasses = Object.entries(required)
      .filter(
        ([termId, externalIri]) =>
          !terms.has(termId) ||
          !shapes.has(termId) ||
          !mappingsArr.some(m => m.termId === termId && m.externalIri === externalIri),
      )
      .map(([termId]) => termId)
    if (missingClasses.length > 0) {
      return yield* Effect.fail(
        new ScriptError({ message: `missing required class mappings: ${missingClasses.join(", ")}` }),
      )
    }
    const keysMatch =
      identity.size === terms.size &&
      identity.size === shapes.size &&
      [...identity.keys()].every(k => terms.has(k) && shapes.has(k))
    if (!keysMatch) {
      return yield* Effect.fail(new ScriptError({ message: "identity mappings do not cover the active pack terms" }))
    }
    for (const [termId, shape] of shapes) {
      if (shape.closed !== true) {
        return yield* Effect.fail(new ScriptError({ message: `${termId}: shape is not closed` }))
      }
    }
    const orderShape = shapes.get("norn.commerce.order")
    const orderFields = Array.isArray(orderShape?.fields) ? orderShape.fields.filter(isRecord) : []
    const lineItems = orderFields.find(f => f.fieldId === "lineItems")
    if (
      !lineItems ||
      lineItems.fieldId !== "lineItems" ||
      lineItems.valueType !== "term_ref" ||
      lineItems.minCount !== 1 ||
      lineItems.maxCount !== 100 ||
      lineItems.targetTermId !== "norn.commerce.order-item" ||
      Object.keys(lineItems).length !== 5
    ) {
      return yield* Effect.fail(
        new ScriptError({ message: "Order.lineItems must require one through one hundred OrderItem references" }),
      )
    }
    const catPath = join(PACK_DIR, `shopify-categories.${TAXONOMY_VERSION}.json`)
    const attrPath = join(PACK_DIR, `shopify-attributes.${TAXONOMY_VERSION}.json`)
    const catSize = yield* fileSize(catPath)
    const attrSize = yield* fileSize(attrPath)
    const maxBytes = 5 * 1024 * 1024
    if (catSize > maxBytes || attrSize > maxBytes) {
      return yield* Effect.fail(new ScriptError({ message: "derived Shopify projection exceeds the 5 MiB limit" }))
    }
    const activeIris = mappingsArr
      .filter(m => m.supersededByMappingId === undefined || m.supersededByMappingId === null)
      .map(m => String(m.externalIri ?? ""))
    if (activeIris.length !== new Set(activeIris).size) {
      return yield* Effect.fail(new ScriptError({ message: "active mapping external IRIs are not unique" }))
    }
    const forbidden = new Set(Array.isArray(contract.forbiddenUses) ? contract.forbiddenUses : [])
    for (const req of [
      "capability_grant",
      "authorization_decision",
      "transition_guard",
      "authoritative_state_mutation",
    ]) {
      if (!forbidden.has(req)) {
        return yield* Effect.fail(
          new ScriptError({ message: "projection contract authority boundary is incomplete" }),
        )
      }
    }
    return makeCheck("closed_pack_structure", "passed", {
      terms: terms.size,
      mappings: mappingsArr.length,
      shapes: shapes.size,
      requiredClasses: Object.keys(required).sort(),
      orderItemCardinality: { minCount: 1, maxCount: 100 },
      derivedBytes: { categories: catSize, attributes: attrSize },
    })
  })
}

// Pinned external OWL 2 RL (`owlrl 7.6.2`) and SHACL (`pyshacl 0.40.1`) oracle runner.
const OWL_SHACL_BRIDGE = `
import json, sys
from pathlib import Path
req = json.loads(sys.stdin.read())
try:
    from owlrl import DeductiveClosure, OWLRL_Semantics
    from pyshacl import validate
    from rdflib import BNode, Graph, Literal, RDF, URIRef
    from rdflib.namespace import OWL, SH, XSD
except ImportError as error:
    print(json.dumps({"checks": [{"name": "owl_shacl_semantics", "status": "skipped", "details": {"reason": f"optional semantic tools unavailable: {error.name}"}}]}))
    raise SystemExit(0)

pack_dir = Path(req["packDir"])
pack = req["pack"]
contract = req["contract"]
ontology = Graph()
shapes_graph = Graph()
ontology.parse(pack_dir / "ontology.owl.ttl", format="turtle")
shapes_graph.parse(pack_dir / "shapes.shacl.ttl", format="turtle")
payload = pack["payload"]
identity = {item["termId"]: item for item in contract["identityMappings"]}
terms = {term["termId"]: term for term in payload["terms"]}
shapes_by_term = {shape["termId"]: shape for shape in payload["shapes"]}
term_class = {term_id: URIRef(item["owlIri"]) for term_id, item in identity.items()}
shape_iri = {term_id: URIRef(item["shapeIri"]) for term_id, item in identity.items()}

def local_name(iri):
    text = str(iri)
    return text.rsplit("/", 1)[-1].rsplit("#", 1)[-1]

def property_iri(term_id, field_id):
    paths = [
        path
        for node in shapes_graph.objects(shape_iri[term_id], SH.property)
        for path in [shapes_graph.value(node, SH.path)]
        if isinstance(path, URIRef) and local_name(path) == field_id
    ]
    if len(paths) != 1:
        raise ValueError(f"{term_id}.{field_id}: expected exactly one SHACL path")
    return paths[0]

def literal(value_type, field_id):
    if value_type == "decimal": return Literal("1.00", datatype=XSD.decimal)
    if value_type == "date_time": return Literal("2026-08-25T00:00:00Z", datatype=XSD.dateTime)
    if value_type == "boolean": return Literal(True, datatype=XSD.boolean)
    if value_type == "integer": return Literal(1, datatype=XSD.integer)
    return Literal(f"semantic-check-{field_id}", datatype=XSD.string)

def add_witness(term_id, node, graph, active):
    key = (term_id, str(node))
    if key in active: return
    active.add(key)
    graph.add((node, RDF.type, term_class[term_id]))
    for field in shapes_by_term[term_id]["fields"]:
        if field["minCount"] == 0: continue
        predicate = property_iri(term_id, field["fieldId"])
        target_type = field["valueType"]
        for index in range(field["minCount"]):
            if target_type == "term_ref":
                target_term = field["targetTermId"]
                if target_term not in term_class: continue
                target = URIRef(f"urn:norn:semantic-check:{term_id}:{field['fieldId']}:{index}")
                graph.add((node, predicate, target))
                add_witness(target_term, target, graph, active)
            elif target_type in {"external_identifier", "category_ref"}:
                target_term = "norn.identity.external-identifier" if target_type == "external_identifier" else "norn.taxonomy.category"
                target = BNode(f"{term_id}-{field['fieldId']}-{index}")
                graph.add((node, predicate, target))
                add_witness(target_term, target, graph, active)
            elif target_type == "iri":
                graph.add((node, predicate, URIRef("urn:norn:semantic-check:evidence")))
            else:
                graph.add((node, predicate, literal(target_type, field["fieldId"])))
    active.remove(key)

data = Graph()
roots = {}
for term_id in terms:
    root = URIRef(f"urn:norn:semantic-check:root:{term_id}")
    roots[term_id] = root
    add_witness(term_id, root, data, set())

conforms, _, report_text = validate(
    data_graph=data, shacl_graph=shapes_graph, ont_graph=ontology,
    inference="none", abort_on_first=False, allow_infos=False,
    allow_warnings=False, meta_shacl=True, advanced=False, do_owl_imports=False,
)
if not conforms:
    raise ValueError(f"positive SHACL corpus did not conform: {report_text[:500]}")

negative = Graph()
for triple in data: negative.add(triple)
line_items = property_iri("norn.commerce.order", "lineItems")
order_root = roots["norn.commerce.order"]
for triple in list(negative.triples((order_root, line_items, None))):
    negative.remove(triple)
neg_conforms, _, _ = validate(
    data_graph=negative, shacl_graph=shapes_graph, ont_graph=ontology,
    inference="none", abort_on_first=False, allow_infos=False,
    allow_warnings=False, meta_shacl=True, advanced=False, do_owl_imports=False,
)
if neg_conforms:
    raise ValueError("negative Order corpus was accepted without lineItems")

combined = Graph()
for triple in ontology: combined.add(triple)
for triple in data: combined.add(triple)
DeductiveClosure(OWLRL_Semantics, axiomatic_triples=False, datatype_axioms=True).expand(combined)
nothing_members = list(combined.triples((None, RDF.type, OWL.Nothing)))
disjoint_pairs = {(str(s), str(t)) for s, _, t in ontology.triples((None, OWL.disjointWith, None))}
if any(s == t for s, t in disjoint_pairs) or nothing_members:
    raise ValueError("OWL closure contains a disjointness inconsistency")

print(json.dumps({"checks": [
    {"name": "shacl_conformance", "status": "passed", "details": {"positiveInstances": len(terms), "negativeOrderLineItems": "rejected"}},
    {"name": "owl_consistency_disjointness", "status": "passed", "details": {"disjointPairs": len(disjoint_pairs), "owlNothingInstances": 0}},
]}))
`

function semanticChecks(pack: JsonRecord, contract: JsonRecord): Effect.Effect<readonly CheckResult[], ScriptError> {
  return Effect.gen(function* () {
    const res = yield* runCapture(["python3", "-c", OWL_SHACL_BRIDGE], {
      cwd: ROOT,
      stdin: JSON.stringify({ packDir: PACK_DIR, pack, contract }),
    })
    if (res.exitCode !== 0) {
      const detail = res.stderr.trim() || res.stdout.trim() || `python3 exited ${res.exitCode}`
      return yield* Effect.fail(new ScriptError({ message: detail }))
    }
    const parsed = yield* Effect.try({
      try: () => JSON.parse(res.stdout) as { readonly checks: readonly CheckResult[] },
      catch: cause => new ScriptError({ message: `invalid semantic bridge output: ${String(cause)}` }),
    })
    return parsed.checks
  })
}

const main = Effect.gen(function* () {
  const checks: CheckResult[] = []
  let versions: JsonRecord = {}
  const inputOutcome = yield* Effect.result(
    Effect.gen(function* () {
      const pack = yield* loadJson(PACK)
      const contract = yield* loadJson(CONTRACT)
      versions = yield* sourceVersions(pack)
      return { pack, contract }
    }),
  )
  if (Result.isFailure(inputOutcome)) {
    checks.push(makeCheck("semantic_check_input", "failed", { reason: String(inputOutcome.failure.message) }))
  } else {
    const { pack, contract } = inputOutcome.success
    const closedRes = yield* Effect.result(runClosedValidator())
    if (Result.isSuccess(closedRes)) {
      checks.push(closedRes.success)
    } else {
      checks.push(makeCheck("closed_registry_validator", "failed", { reason: closedRes.failure.message }))
    }
    const structRes = yield* Effect.result(structuralChecks(pack, contract))
    if (Result.isSuccess(structRes)) {
      checks.push(structRes.success)
    } else {
      checks.push(makeCheck("closed_pack_structure", "failed", { reason: structRes.failure.message }))
    }
    if (!checks.some(item => item.name === "closed_registry_validator" && item.status === "failed")) {
      const semRes = yield* Effect.result(semanticChecks(pack, contract))
      if (Result.isSuccess(semRes)) {
        checks.push(...semRes.success)
      } else {
        checks.push(makeCheck("owl_shacl_semantics", "failed", { reason: semRes.failure.message }))
      }
    }
  }

  const status = checks.some(c => c.status === "failed")
    ? "failed"
    : checks.some(c => c.status === "skipped")
      ? "incomplete"
      : "semantic-checked"
  yield* writeFileText(
    REPORT,
    `${JSON.stringify({ status, checks, sourceVersions: versions }, null, 2)}\n`,
  )
  return status === "semantic-checked" ? 0 : 1
})

if (import.meta.main) {
  await Effect.runPromise(runMain(main))
}
