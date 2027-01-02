export const FULL_COVERAGE_NORN = `domain full_coverage version 1.0.0
  scoped_by org, environment
  access full_coverage.desk
  timezone "Africa/Cairo"

refusals
  | bad_state as precondition
  | not_allowed as permission
  | already_booked as conflict
  | bad_input as invalid
  | over_limit as limit

object Customer [core.Process]
  code as Text up to 64 bytes, non_blank, create_only, unique
  active as Bool
  joined as Date
  created_at as Instant
  tier as bronze | silver | gold
  currency as EGP | USD
  note as Text up to 128 bytes?

object Tag [core.Process]
  immutable
  label as Text up to 32 bytes

object Wallet [finance.CashContainer]
  balance as 0.00 to 1000000.00, additive
  credit_line as -1000.00 to 1000000.00, semi_additive
  rate as 0.00 to 100.00, non_additive
  signed_count as Integer
  non_neg_count as NonNegative Integer
  pos_count as Positive Integer
  any_dec as Decimal(3)
  pos_money as Positive Money in currency
  currency as EGP | USD
  duration as 0 to 1440 unit ucum.min
  weight as 0 to 500 unit kg
  secret_score as 0 to 100, restricted to full_coverage.secret
  masked_pin as Text up to 16 bytes, protected by full_coverage.pii
  entry_count as derived_count Posting via wallet
    | hi 100000
    | where not reversed
  net_posted as derived_sum Posting.amount via wallet as -1000000.00 to 1000000.00 in currency, additive
    | where not reversed
    | negate_when is_reversal
  ledger cash on balance, unit minor_unit
  ledger overdraft on credit_line, unit minor_unit, allow_negative
  law positive_count for w
    require w.pos_count > 0
  law active_balance for w
    when w.non_neg_count >= 0 require w.balance >= 0.00

object Posting [core.Process]
  reversible latest_first by wallet
  amount as 0.01 to 100000.00 in wallet.currency, additive
  link wallet to Wallet (one)

object Adjustment [core.Process]
  reversible any
  reason as Text up to 64 bytes

object Slot [core.Process]
  resource as Text up to 32 bytes
  starts_at as Instant
  ends_at as Instant
  no overlap global_slot on starts_at to ends_at
  no overlap per_resource on starts_at to ends_at per resource

object LineItem [core.Process]
  qty as 1 to 1000

object Voucher [core.Process] linear
  code as Text up to 32 bytes, unique

object Order [commerce.SalesOrder] affine
  total as 0.00 to 1000000.00
  confirmed as Bool
  receipt_digest as Text up to 128 bytes
  owner_code as through owner.code
  owner_tier as snapshot owner.tier
  link owner to Customer
  link reviewer to Customer (optional)
  link watchers to Customer (many)
  link approvers to Customer (oneOrMore)
  owns items of LineItem max 25
  owns archive_items of LineItem max 10, no_cascade
  states starts at open
    | open -> settled by settle
    | settled -> confirmed by confirm
    | immutable confirmed

action expire
  pins order as Order, slot as Slot
  takes
    | win_start as Instant
    | win_end as Instant
  requires
    | not intervals_overlap(slot.starts_at, slot.ends_at, input.win_start, input.win_end) else already_booked
  set
    | order.confirmed = false
    | order.receipt_digest = "expired"
    | order.reviewer = none

action reverse_posting
  pins wallet as Wallet, orig as Posting
  creates rev as Posting
  reverses orig as rev
  set
    | rev.amount = orig.amount
    | rev.wallet = wallet

action settle confidential full_coverage.secret
  access full_coverage.desk
  consumes order as Order
  pins buyer as Wallet, seller as Wallet, cust as Customer
  creates item as LineItem
  owns order.items from lines
  takes
    | note as Customer.note
    | delta as 0 to 100
    | bonus as 0.00 to 50.00
  requires
    | order.status is open else bad_state
    | order.status is not confirmed else already_booked
    | cust.note is present else bad_input
    | not (cust.note is absent) else bad_input
    | cust.active == true and input.delta != 0 or input.delta >= 1 else bad_input
    | input.delta > 0 and input.delta <= 100 and input.delta < 101 else over_limit
    | len(trim(cust.code)) > 0 else bad_input
    | abs(min(input.delta, max(1, round(input.delta)))) >= 1 else over_limit
  set
    | order.status = settled
    | order.confirmed = false
    | buyer.signed_count = -input.delta + 10 - 2 * 1
    | buyer.secret_score = declassify(buyer.secret_score, full_coverage.secret, audit_summary)
    | item.qty = 1
  transfer order.total on cash from buyer to seller
  timer auto_expire after "PT1H" run expire

action confirm
  pins order as Order
  accept receipt ref payment_ref manifest "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef" into receipt_digest
  perform erp create Payment(order = ids.order)
  set
    | order.confirmed = true
    | order.status = confirmed

view wallet_summary
  from Wallet
  access full_coverage.desk
  |> only balance >= 0.00
  |> group by currency
  |> show currency, wallets = count(), total = sum(balance), lowest = min(balance), highest = max(balance)
  |> sort by currency asc, total desc
  |> limit 20 max 100

goal balance_goal
  constraints positive_count
  objectives
    | minimize_total | wallet_summary.total | min per 100 EGP | weight 3 in 1 to 5
    | maximize_count | wallet_summary.wallets | max per 1 unit | weight 2 in 1 to 5

permissions desk
  role admin
    | can run all
    | can reveal full_coverage.secret
    | can declassify full_coverage.secret
  role clerk
    | can run settle, confirm

labels ui_base layer base, require [en]
  | objectType Order | en "Order"
  | property Order.total | en "Total"
  | enumValue Customer.tier.gold | en "Gold"
  | action settle | en "Settle order"
  | rule positive_count | en "Count positive"
  | law active_balance | en "Active balance"
  | page desk.overview | en "Overview"
  | uiString full_coverage.submit_btn | en "Submit"
  | refusal bad_state | en "Order is not open"

labels ui_industry layer industry, require [en]
  | uiString full_coverage.sector | en "Retail"

labels ui_tenant layer tenant, require [en]
  | uiString full_coverage.brand | en "Acme"
`

export const LIVE_WORKFLOW_NORN = `domain leave_visual version 1.0.0
  scoped_by org, environment
  access leave_visual.reader

refusals
  | missing_name as invalid
  | bad_days as precondition
  | wrong_stage as precondition
  | same_actor as permission

object LeaveRequest [core.Process]
  reference as Text up to 120 bytes, unique
  employee_name as Text up to 120 bytes
  days as 1 to 365
  stage as draft | pending | approved | declined
  created_by as Text up to 256 bytes
  updated_by as Text up to 256 bytes

action submit_leave
  access leave_visual.workflow_access
  creates req as LeaveRequest
  takes
    | reference as Text up to 120 bytes
    | employee_name as Text up to 120 bytes
    | days as Positive Integer
  requires
    | len(trim(input.employee_name)) > 0 else missing_name
    | input.days <= 365 else bad_days
  set
    | req.reference = input.reference
    | req.employee_name = input.employee_name
    | req.days = input.days
    | req.stage = pending
    | req.created_by = actor.id
    | req.updated_by = actor.id

action approve_leave
  access leave_visual.workflow_access
  pins req as LeaveRequest
  requires
    | req.stage is pending else wrong_stage
    | actor.id != req.created_by else same_actor
  set
    | req.stage = approved
    | req.updated_by = actor.id

permissions reader
  role editor
  role reviewer

permissions workflow_access
  role editor
    | can run submit_leave
  role reviewer
    | can run approve_leave
`

export const LIVE_WORKFLOW_SCENARIO: Record<string, unknown> = {
  name: "leave-visual-actor-refusals",
  org: "org_demo",
  env: "dev",
  steps: [
    {
      op: "action",
      actionId: "leave_visual.submit_leave",
      idempotencyKey: "sub-unauth",
      actor: { userId: "bob", roles: ["reviewer"] },
      input: { ids: { req: "lr-0" }, input: { reference: "LR-0", employee_name: "Bob", days: 2 } },
      expect: { refusalCode: "action.permission_denied" },
    },
    {
      op: "action",
      actionId: "leave_visual.submit_leave",
      idempotencyKey: "sub-1",
      actor: { userId: "alice", roles: ["editor"] },
      input: { ids: { req: "lr-1" }, input: { reference: "LR-1", employee_name: "Alice", days: 4 } },
      expect: { assertReceipt: true },
    },
    {
      op: "action",
      actionId: "leave_visual.approve_leave",
      idempotencyKey: "app-unauth",
      actor: { userId: "alice", roles: ["editor"] },
      input: { ids: { req: "lr-1" }, input: {} },
      expect: { refusalCode: "action.permission_denied" },
    },
    {
      op: "action",
      actionId: "leave_visual.approve_leave",
      idempotencyKey: "app-sod",
      actor: { userId: "alice", roles: ["reviewer"] },
      input: { ids: { req: "lr-1" }, input: {} },
      expect: { refusalCode: "leave_visual.same_actor" },
    },
    {
      op: "action",
      actionId: "leave_visual.approve_leave",
      idempotencyKey: "app-ok",
      actor: { userId: "bob", roles: ["reviewer"] },
      input: { ids: { req: "lr-1" }, input: {} },
      expect: { assertReceipt: true },
    },
    {
      op: "get_object",
      type: "leave_visual.LeaveRequest",
      id: "lr-1",
      actor: { userId: "bob", roles: ["reviewer"] },
      expect: { fields: { stage: "approved", created_by: "alice", updated_by: "bob" } },
    },
  ],
}

export const IFC_LEAK_VISUAL_NORN = `domain leak_vis version 1.0.0
  scoped_by org, environment
  access leak_vis.desk

object Box [inventory.Location]
  secret_weight as 0 to 1000, restricted to leak_vis.secret
  public_flag as Bool

action leak_it
  pins box as Box
  set
    | box.public_flag = box.secret_weight > 500

permissions desk
  role clerk
`
