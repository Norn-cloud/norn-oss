# Business party and organization

This pack uses Norn's `core.Agent`, `location.Site`, `agree.Agreement`, and `core.Evidence` contracts. Facilities link to existing `org.OrgUnit` records. Organizational roles and memberships use the foundation's `org.Membership` model.

| Object | Governed operations |
| --- | --- |
| `directory.Party` | Create an active person, organization, or system with an optional contact email and deactivate it by ID. Party codes are unique. |
| `directory.Facility` | Register a site under an existing organizational unit. The facility code supplies the inherited site code. |
| `directory.Agreement` | Create a draft linked to two parties, activate it, and terminate it. Termination discharges the affine lifecycle. An agreement can be open-ended, and an end date must fall on or after the start date. |
| `directory.Document` | Record immutable evidence with the caller and commit time. Each source system and source reference pair can be recorded once. |

The four vocabularies define party, agreement and document kinds and supported currencies. The marking catalog applies `pii_contact` to `directory.Party.email` and `directory.Document.contact_email` and `audit_restricted` to both document digests. Direct reads mask contact email and show the last four characters of document digests. Authorized reveals are governed separately.

`org_admin` creates and deactivates parties. `branch_operator` can register facilities. `finance_controller` manages agreements and records documents. `org_admin` can also perform those operations. `auditor` can read all four types with field masking and has zero write or reveal grants. `member` can read parties and facilities. Agreement and document reads are denied by default for a plain member. Every grant is scoped to the organization and environment.

The agreement currency uses the registry's ISO 4217 value type. The scenario seeds its organizational unit from `scenarios/org-unit.fixture.ts`.

## Foundation behavior

- The inherited agreement status enum permits draft, active, suspended and terminated. This pack's governed transitions cover activation and termination.
- The facility inherits the site's `primary(site_code)` identity and adds `facility_id(id)`.
- The scenario checks that agreement creation links to a party with a marked email and that deactivation changes the party's unmarked `active` field while its email stays masked.

## Verification

See the [registry verification commands](../../README.md#verify-the-business-packs).
