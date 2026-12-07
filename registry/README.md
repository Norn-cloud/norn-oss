# Ontology registry

[catalog.json](catalog.json) lists packs by ID, kind, path, dependencies, and
profile pin. Both pack paths and projection evidence paths are relative to the
repository root. Each optional `artifacts` path is relative to its pack. Packs
without that field use their existing registry layout.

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
[packs/projection.toml](packs/projection.toml) records reviewed mappings between
ontology terms.

## Business packs

| Pack | Model | Business dependencies |
| --- | --- | --- |
| [business-party-org](packs/business-party-org) | Parties, facilities, agreements, and document evidence | |
| [business-accounting](packs/business-accounting) | Ledger, invoice and payment lifecycles, and tax rules | business-party-org |
| [business-treasury](packs/business-treasury) | Cash custody, payout commitments, and reconciliation | business-party-org |
| [business-commerce](packs/business-commerce) | Products, inventory, commitments, and shipments | business-party-org |
| [business-work-hr](packs/business-work-hr) | Work, time, approvals, and payroll | business-party-org |
| [business-xpa](packs/business-xpa) | Provenanced market observations and planning questions | business-work-hr (transitively business-party-org) |

The Git distribution uses [norn-packs.json](norn-packs.json) and `packs/` at its
root. With a checkout of that distribution, run
`norn add business-accounting --from /path/to/pack-distribution` from your
project. Add each business dependency separately. Once copied, compile the
pack's `src` for your project's organization and environment. The committed
`compiled/artifacts.json` arrays use each pack's demo scope and the same
artifact envelopes accepted by `norn check` and `norn test`.

## Verify the business packs

Run from the repository root with the Beta 7.3 CLI. Set `pack` to any name in
the table. The examples use a common set of foundations for the scenarios.

```bash
pack=business-accounting
path="registry/packs/$pack"
scope=(--org org_demo --env env_test)
bases=(--base registry/core/artifacts)
for base in rea org place time goals governance agreements data analytics sources canon; do
  bases+=(--base "registry/packs/$base/artifacts")
done
if [[ "$pack" != business-party-org ]]; then
  bases+=(--base registry/packs/business-party-org/compiled/artifacts.json)
fi
if [[ "$pack" == business-xpa ]]; then
  bases+=(--base registry/packs/business-work-hr/compiled/artifacts.json)
fi

norn check --artifacts "$path/compiled/artifacts.json" "${scope[@]}" "${bases[@]}" \
  --strict-anchoring --forbid-structural-duplicates --forbid-unscoped-reads

if [[ "$pack" == business-xpa ]]; then
  norn test --source "$path/src/xpa.ts" "${scope[@]}" "${bases[@]}" "$path/scenarios"
else
  norn test --artifacts "$path/compiled/artifacts.json" "${scope[@]}" "${bases[@]}" "$path/scenarios"
fi
```

To regenerate the artifact arrays, compile each pack's main module from the
repository root. The separate `xpa-questions.ts` module supplies questions
and a dashboard to the corresponding CLI compilers.

```bash
module="${pack#business-}"
norn compile "$path/src/$module.ts" "${scope[@]}" --out "$path/compiled/artifacts.json"
```
