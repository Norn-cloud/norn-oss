import { Norn } from "@norn/authoring"

export const law = Norn.law({
  "id": "erpnext.no_unpaid_ship.law",
  "title": "No order ships unpaid.",
  "version": "0.1.0",
  "law": {
    "id": "erpnext.no_unpaid_ship",
    "lawVersion": "0.1",
    "modality": {
      "kind": "never"
    },
    "owner": "erpnext.controls",
    "provenance": {
      "source": "authoring_sdk",
      "sourcePath": "fixtures/law-ir/laws.source.ts"
    },
    "rationale": "No order ships unpaid.",
    "response": {
      "expression": {
        "body": {
          "lets": [
            { "id": 0, "op": { "kind": "read", "path": { "alias": "self", "property": "status" } }, "ty": { "kind": "enum", "values": ["draft", "open", "shipped"] } },
            { "id": 1, "op": { "kind": "const", "value": { "kind": "enum", "value": "shipped" } }, "ty": { "kind": "enum", "values": ["shipped"] } },
            { "id": 2, "op": { "fun": "eq", "kind": "bin", "lhs": 0, "rhs": 1 }, "ty": { "kind": "bool" } },
            { "id": 3, "op": { "kind": "read", "path": { "alias": "self", "property": "paid" } }, "ty": { "kind": "bool" } },
            { "id": 4, "op": { "kind": "const", "value": { "kind": "bool", "value": false } }, "ty": { "kind": "bool" } },
            { "id": 5, "op": { "fun": "eq", "kind": "bin", "lhs": 3, "rhs": 4 }, "ty": { "kind": "bool" } },
            { "id": 6, "op": { "fun": "and", "kind": "bin", "lhs": 2, "rhs": 5 }, "ty": { "kind": "bool" } }
          ],
          "result": 6
        },
        "params": []
      },
      "kind": "predicate"
    },
    "scope": {
      "objectTypes": [
        "erpnext.SalesOrder"
      ],
      "root": {
        "id": "erpnext",
        "kind": "app"
      }
    },
    "severity": "error",
    "subject": "erpnext.SalesOrder"
  },
  "dependencies": [
    {
      "artifactId": "erpnext.SalesOrder.entity",
      "kind": "entity",
      "required": true,
      "version": "0.1.0"
    }
  ]
})
