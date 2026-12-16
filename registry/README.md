# Ontology registry

[Registry reference](API.md)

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

## Business packs

| Pack | Model | Business dependencies |
| --- | --- | --- |
| [business-party-org](packs/business-party-org) | Parties, facilities, agreements, and document evidence | |
| [business-accounting](packs/business-accounting) | Ledger, invoice and payment lifecycles, and tax rules | business-party-org |
| [business-treasury](packs/business-treasury) | Cash custody, payout commitments, and reconciliation | business-party-org |
| [business-commerce](packs/business-commerce) | Products, inventory, commitments, and shipments | business-party-org |
| [business-work-hr](packs/business-work-hr) | Work, time, approvals, and payroll | business-party-org |
| [business-xpa](packs/business-xpa) | Provenanced market observations and planning questions | business-work-hr (transitively business-party-org) |

From a project, add dependencies separately, then run
`norn add business-accounting --from /path/to/pack-distribution`
(see [norn-packs.json](norn-packs.json)). Review upstream changes with
`norn pack diff business-accounting` and apply them with
`norn pack update business-accounting`. Compile `src` for your
project's org and env. Committed `compiled/artifacts.json` arrays use each pack's
demo scope and the same envelopes accepted by `norn check` and `norn test`.

## Verify the business packs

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

if [[ "$pack" == business-xpa ]]; then
  norn test --source "$path/src/xpa.ts" "${scope[@]}" "${bases[@]}" "$path/scenarios"
else
  norn test --artifacts "$path/compiled/artifacts.json" "${scope[@]}" "${bases[@]}" "$path/scenarios"
fi
```

Regenerate a pack's artifact array from its main module (`xpa-questions.ts`
supplies questions and a dashboard to `norn question` / `norn dashboard`):

```bash
module="${pack#business-}"
norn compile "$path/src/$module.ts" "${scope[@]}" --out "$path/compiled/artifacts.json"
```
