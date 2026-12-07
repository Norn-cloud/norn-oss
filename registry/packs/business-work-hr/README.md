# Business work and HR

| Object | Foundation | Governed operations |
| --- | --- | --- |
| `work.WorkEffort` | `core.TimeInterval` | Plan, start, complete, or cancel a shift, repair, production job, melt job, or task. |
| `work.TimeEntry` | `core.TimeInterval` | Record immutable attendance, leave movement, or overtime. A correction is a new entry. |
| `work.PayrollRun` | `core.Commitment` | Prepare a batch commitment between the employer and a payroll clearing organization. Independent approval changes the commitment to promised and records the approval in the same commit. |
| `work.PayrollRunBudget` | `core.Resource` | Track the available payroll balance under the run's ID. Preparation creates the run and its budget in one commit. |
| `work.Payslip` | `core.Claim` | Issue one claim per active person per approved run. Issuance requires an active employment agreement between the employee and employer. It links the parties, run, and agreement and consumes available budget in the same commit. |
| `work.WorkApproval` | `gov.Approval` | Request and independently approve or reject leave, shift swaps, rosters, or attendance exceptions. |
| `work.WorkInspection` | `gov.Inspection` | Record an immutable repair, quality, or safety inspection with the authenticated caller as inspector. |
| `work.WorkPolicy` | `gov.Norm` | Publish branch rules for labour, leave accrual, payroll, or commissions. |

The foundation enforces proper half-open time intervals. Payroll preparation and work approval use the authenticated caller as the preparer or requester. Approval actions use the authenticated caller as the decision maker and reject self-approval. A payroll run has an optional link to the foundation's `core.Resource` interface.

`hr_admin` and `payroll_admin` can read and operate efforts, time entries, work approvals, and work policies. `payroll_admin` also prepares and approves payroll runs, reads their available balances and issues payslips. `hr_auditor` and `auditor` can read batch commitments and payslips with compensation masked by the shared marking policy. The payroll-only balance keeps changes in available budget from revealing individual claims to auditors.

`work_inspector` and `hr_admin` can record inspections. `hr_admin`, `hr_auditor`, and `auditor` can read them directly. `branch_manager` has slice-only grants on efforts, time entries, payslips, and inspections. A downstream branch action must verify an active `org.Membership` against the record's branch before it uses those grants.

## Verification

See the [registry verification commands](../../README.md#verify-the-business-packs).
