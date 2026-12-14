#!/usr/bin/env bun
/** Run bounded OWL 2 RL and SHACL differential checks over the v0 registry. */
import { join, relative } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  readFileText,
  repoRootFromScript,
  runCapture,
  runMain,
  writeLine,
} from "../../../scripts/ci/lib/runtime.ts"

const ROOT = repoRootFromScript(import.meta.dir, 3)
const REGISTRY = join(ROOT, "verification/ontology/registry-v0.json")
const FIXTURE = join(ROOT, "verification/ontology/fixtures/registry-conformance-v0.json")

type JsonRecord = Record<string, unknown>

function isRecord(value: unknown): value is JsonRecord {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function loadJson(path: string): Effect.Effect<JsonRecord, AppError> {
  return Effect.gen(function* () {
    const text = yield* readFileText(path)
    const value = yield* Effect.try({
      try: () => JSON.parse(text) as unknown,
      catch: cause => new ScriptError({ message: `${relative(ROOT, path)}: invalid JSON: ${String(cause)}` }),
    })
    if (!isRecord(value)) {
      return yield* Effect.fail(new ScriptError({ message: `${relative(ROOT, path)}: root must be an object` }))
    }
    return value
  })
}

const DIFFERENTIAL_BRIDGE = `
import json, sys
from dataclasses import dataclass
from pathlib import Path
from urllib.parse import quote
from owlrl import DeductiveClosure, OWLRL_Semantics
from pyshacl import validate
from rdflib import Graph, Literal, RDF, RDFS, URIRef
from rdflib.namespace import SH, XSD

req = json.loads(sys.stdin.read())
ROOT = Path(req["root"])
registry = req["registry"]
fixture = req["fixture"]
INSTANCE_ROOT = "urn:norn:ontology-differential:"

@dataclass(frozen=True)
class Term:
    term_id: str
    class_iri: URIRef
    shape_iri: URIRef
    shape: dict

def require(cond, msg):
    if not cond:
        raise ValueError(msg)

def local_name(iri):
    text = str(iri)
    return text.rsplit("/", 1)[-1].rsplit("#", 1)[-1]

terms = {}
ontology = Graph()
shapes = Graph()
for bundle in registry["bundles"]:
    directory = ROOT / bundle["directory"]
    pack = json.loads((directory / bundle["artifacts"]["canonical"]["path"]).read_text(encoding="utf-8"))["payload"]
    contract = json.loads((directory / bundle["artifacts"]["projectionContract"]["path"]).read_text(encoding="utf-8"))
    mapping = {item["termId"]: item for item in contract["identityMappings"]}
    shape_by_term = {item["termId"]: item for item in pack["shapes"]}
    ontology.parse(directory / bundle["artifacts"]["owl"]["path"], format="turtle")
    shapes.parse(directory / bundle["artifacts"]["shacl"]["path"], format="turtle")
    for item in pack["terms"]:
        term_id = item["termId"]
        require(term_id not in terms, f"duplicate term {term_id}")
        terms[term_id] = Term(
            term_id=term_id,
            class_iri=URIRef(mapping[term_id]["owlIri"]),
            shape_iri=URIRef(mapping[term_id]["shapeIri"]),
            shape=shape_by_term[term_id],
        )

def property_iri(term, field_id):
    matches = []
    for property_node in shapes.objects(term.shape_iri, SH.property):
        path = shapes.value(property_node, SH.path)
        if isinstance(path, URIRef) and local_name(path) == field_id:
            matches.append(path)
    require(len(matches) == 1, f"{term.term_id}.{field_id}: expected one SHACL property path")
    return matches[0]

def literal(value_type, value):
    if value_type in {"iri", "category_ref", "external_identifier"}: return URIRef(str(value))
    if value_type == "boolean": return Literal(value, datatype=XSD.boolean)
    if value_type == "integer": return Literal(value, datatype=XSD.integer)
    if value_type == "decimal": return Literal(str(value), datatype=XSD.decimal)
    if value_type == "date": return Literal(str(value), datatype=XSD.date)
    if value_type == "date_time": return Literal(str(value), datatype=XSD.dateTime)
    return Literal(str(value), datatype=XSD.string)

def witness_required_fields(graph, node, term_id, stack):
    key = (node, term_id)
    if key in stack: return
    stack.add(key)
    term = terms[term_id]
    graph.add((node, RDF.type, term.class_iri))
    for field in term.shape["fields"]:
        if int(field["minCount"]) == 0: continue
        predicate = property_iri(term, field["fieldId"])
        if any(graph.objects(node, predicate)): continue
        if field["valueType"] == "term_ref":
            target_id = field["targetTermId"]
            target = URIRef(f"{INSTANCE_ROOT}witness:{quote(str(node), safe='')}:{quote(target_id, safe='')}")
            graph.add((node, predicate, target))
            witness_required_fields(graph, target, target_id, stack)
        else:
            graph.add((node, predicate, literal(field["valueType"], f"witness-{field['fieldId']}")))
    stack.remove(key)

def instance_graph(instance):
    graph = Graph()
    focus = URIRef(f"{INSTANCE_ROOT}{quote(instance['instanceId'], safe='')}")
    term = terms[instance["termId"]]
    graph.add((focus, RDF.type, term.class_iri))
    predicates = {}
    fields = {field["fieldId"]: field for field in term.shape["fields"]}
    for field_id, values in instance["values"].items():
        field = fields[field_id]
        predicate = property_iri(term, field_id)
        predicates[field_id] = predicate
        for index, value in enumerate(values):
            if field["valueType"] == "term_ref":
                target = URIRef(f"{INSTANCE_ROOT}{quote(instance['instanceId'], safe='')}:{quote(field_id, safe='')}:{index}")
                graph.add((focus, predicate, target))
                witness_required_fields(graph, target, str(value), set())
            else:
                graph.add((focus, predicate, literal(field["valueType"], value)))
    return graph, predicates

DeductiveClosure(OWLRL_Semantics, axiomatic_triples=False, datatype_axioms=True).expand(ontology)
for case in fixture["membershipCases"]:
    child = terms[case["termId"]].class_iri
    parent = terms[case["targetTermId"]].class_iri
    entailed = child == parent or (child, RDFS.subClassOf, parent) in ontology
    require(entailed is case["expected"], f"OWL-RL membership disagreement for {case['name']}: expected {case['expected']}, got {entailed}")

for case in fixture["instanceCases"]:
    data, predicates = instance_graph(case["instance"])
    conforms, report, report_text = validate(
        data_graph=data, shacl_graph=shapes, ont_graph=ontology,
        inference="none", abort_on_first=False, allow_infos=False,
        allow_warnings=False, meta_shacl=True, advanced=False, do_owl_imports=False,
    )
    require(bool(conforms) is case["expected"], f"SHACL disagreement for {case['name']}: expected {case['expected']}, got {bool(conforms)}\\n{report_text}")
    if not case["expected"]:
        field_id = case["expectedPath"].split(".")[-1].split("[")[0]
        expected_path = predicates[field_id]
        result_paths = {path for path in report.objects(None, SH.resultPath) if isinstance(path, URIRef)}
        require(expected_path in result_paths, f"SHACL rejection for {case['name']} did not identify {field_id}")

print(json.dumps({"membershipCases": len(fixture["membershipCases"]), "instanceCases": len(fixture["instanceCases"])}))
`

const main: Effect.Effect<void, AppError> = Effect.gen(function* () {
  const registry = yield* loadJson(REGISTRY)
  const fixture = yield* loadJson(FIXTURE)
  const res = yield* runCapture(["python3", "-c", DIFFERENTIAL_BRIDGE], {
    cwd: ROOT,
    stdin: JSON.stringify({ root: ROOT, registry, fixture }),
  })
  if (res.exitCode !== 0) {
    const detail = res.stderr.trim() || res.stdout.trim() || `python3 exited ${res.exitCode}`
    return yield* Effect.fail(new ScriptError({ message: `ontology semantic validation failed: ${detail}` }))
  }
  const summary = yield* Effect.try({
    try: () => JSON.parse(res.stdout) as { readonly membershipCases: number; readonly instanceCases: number },
    catch: cause => new ScriptError({ message: `ontology semantic validation failed: ${String(cause)}` }),
  })
  yield* writeLine(
    `ontology semantic differential passed: ${summary.membershipCases} OWL-RL entailments, ${summary.instanceCases} SHACL decisions`,
  )
  yield* writeLine("scope: finite reviewed v0 registry fixtures; semantic oracle only, never transition authority")
})

if (import.meta.main) {
  await Effect.runPromise(runMain(main))
}
