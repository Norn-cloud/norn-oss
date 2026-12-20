# Ontology registry

[Feature records](features) connect a user-visible capability to implementation
paths, contracts, named checks and a concrete end state. `evidenceScope`
describes what the evidence covers. The engine gate resolves HTTP operations
against the host table, laws and checkers against production symbols, and
proof and model names against enrolled modules. These structural checks
establish that a reference exists. Only the relevant proof or model run can
establish its result. A sample workflow covers the actors and inputs it runs.

[catalog.json](catalog.json) lists packs by ID, kind, path, dependencies, and
profile pin. Pack and projection evidence paths are repository-relative.
Optional `artifacts` paths are pack-relative.

| Kind | Purpose | Packs |
| --- | --- | --- |
| `foundation` | Shared concepts, contracts, and laws that other packs build on. | core, rea, org, place, time, goals, governance, agreements, data, analytics, sources, canon |
| `domain` | Vendor-independent business and technical models. | The six business packs below, compute-units, cloud, ml, tracking |
| `normative` | Policy, approval rules, privacy, and locale conventions. | locale-ar, messaging-approvals, privacy |
| `connector` | Adapters that map external records and operations to registry models. | erpnext, odoo, shopify, stripe, google-sheets, live |
| `overlay` | Tenant or vertical specializations composed on top of shared packs. | Reserved |

Use `kind` for the registry taxonomy. The original `category` field still
describes the existing artifact grouping, including the connector artifacts
shipped with the messaging approval pack.
`norn-gate registry projection` prints reviewed mappings between ontology
terms.

### Mapping review

A pack's `artifacts/` directory supplies executable definitions to the CLI and
Rivet foundation. The [canon](packs/canon/proposals) and
[workforce](packs/org/proposals) crosswalks are archived proposals. Each still
needs an identified reviewer. Their original bytes and historical source
paths are retained for comparison. Their proposed external correspondences
supply no authority for a type assertion. The business objects, interfaces
and laws in both packs remain in the foundation.

Existing cells keep their installed foundation and original receipts on
reopen. An ordinary app plan can still use the installed business types.
A new ontology pack in scope of a retained, unreviewed crosswalk fails
registry validation. Changing the startup bundle cannot migrate that base
or ratify its mappings.

A mapping ID is unique within its pack. Both `map.*` and `mapping.*` IDs
occur in the registry. Each dot-separated component must be nonempty and
contain only ASCII letters, digits, hyphens or underscores.

Regenerate accepted mappings from their typed sources after review. Include
the pinned upstream evidence and reviewer, and a ratifier for an exact match.
Run normal artifact admission on the resulting registry. Changing an ID or a
confidence score cannot supply missing review evidence.

## Business packs

| Pack | Model | Business dependencies |
| --- | --- | --- |
| [business-party-org](packs/business-party-org) | Parties, facilities, agreements, and document evidence | |
| [business-accounting](packs/business-accounting) | Ledger, invoice and payment lifecycles, and tax rules | business-party-org |
| [business-treasury](packs/business-treasury) | Cash custody, payout commitments, and reconciliation | business-party-org |
| [business-commerce](packs/business-commerce) | Products, inventory, commitments, and shipments | business-party-org |
| [business-work-hr](packs/business-work-hr) | Work, time, approvals, and payroll | business-party-org |
| [business-xpa](packs/business-xpa) | Provenanced market observations and planning questions | business-work-hr (transitively business-party-org) |

The [registry index](norn-packs.json) describes a separate distribution rooted at this directory. The checked-in arrays preserve historical scoped fixtures. Legacy `@norn/authoring` source cannot be recompiled with the v2 CLI. Use the [root index](../norn-packs.json) for editable v2 examples and [pack installation](../packs/README.md) for the copy and review workflow.

## Check the archived business definitions

Run from the repository root with `norn`. `--foundation` (or `--base std`) loads
all canonical foundation packs (`core`, `quantity-units`, `rea`, `org`, `place`,
`time`, `data`, `goals`, `governance`, `agreements`, `canon`, `analytics`,
`sources`) plus `privacy` markings. Governed or sensitive types need
`norn.read` or `norn.read.slice` coverage. Slice access alone grants no direct reads.

```bash
pack=business-accounting
path="registry/packs/$pack"
scope=(--org org_demo --env env_test)
bases=(--foundation)
if [[ "$pack" != business-party-org ]]; then
  bases+=(--base registry/packs/business-party-org/compiled/artifacts.json)
fi
if [[ "$pack" == business-xpa ]]; then
  bases+=(--base registry/packs/business-work-hr/compiled/artifacts.json)
fi

norn check --artifacts "$path/compiled/artifacts.json" "${scope[@]}" "${bases[@]}" \
  --strict-anchoring --forbid-structural-duplicates
```

An admitted artifact array tells you which definitions passed structural checks. The archived accounting scenario still sends a legacy `display_name` input that the current action refuses. Historical question and dashboard scenarios can also require source declarations absent from the arrays. For a runnable workflow use the [typed purchasing example](../fixtures/examples/purchase-requests) and its scenarios.
