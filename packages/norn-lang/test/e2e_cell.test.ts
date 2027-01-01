import { describe, expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { resolve } from "node:path"
import { testNorn } from "../src/runner.ts"
import { ROWS_NORN, TILL_NORN } from "./fixtures.ts"

const ROOT = resolve(import.meta.dir, "../../..")

const LEAVE_NORN = `domain leave_demo version 1.0.0
  scoped_by org, environment
  access leave_demo.reader

refusals
  | missing_name as invalid
  | bad_days as precondition
  | wrong_stage as precondition
  | same_actor as permission

object LeaveRequest [core.Process]
  reference as Text up to 120 bytes, unique
  employee_name as Text up to 120 bytes
  start_date as Date
  end_date as Date
  days as 1 to 365
  stage as draft | pending | approved | declined
  created_by as Text up to 256 bytes
  updated_by as Text up to 256 bytes
  updated_at as Instant

action submit_leave
  access leave_demo.workflow_access
  creates req as LeaveRequest
  takes
    | reference as Text up to 120 bytes
    | employee_name as Text up to 120 bytes
    | start_date as Date
    | end_date as Date
    | days as Positive Integer
  requires
    | len(trim(input.employee_name)) > 0 else missing_name
    | input.days <= 365 else bad_days
  set
    | req.reference = input.reference
    | req.employee_name = input.employee_name
    | req.start_date = input.start_date
    | req.end_date = input.end_date
    | req.days = input.days
    | req.stage = pending
    | req.created_by = actor.id
    | req.updated_by = actor.id
    | req.updated_at = now

action approve_leave
  access leave_demo.workflow_access
  pins req as LeaveRequest
  requires
    | req.stage is pending else wrong_stage
    | actor.id != req.created_by else same_actor
  set
    | req.stage = approved
    | req.updated_by = actor.id
    | req.updated_at = now

permissions reader
  role editor
  role reviewer

permissions workflow_access
  role editor
    | can run submit_leave
  role reviewer
    | can run approve_leave
`

describe("norn-lang end-to-end live cell execution via real norn test", () => {
  test("rows.norn passes the real 14-step rows.scenario.json (authz, replay, ownedRows, laws, noOverlap)", async () => {
    const scenario = JSON.parse(
      readFileSync(resolve(ROOT, "crates/norn-cli/tests/fixtures/v2/batch/rows.scenario.json"), "utf8"),
    ) as Record<string, unknown>

    const result = await testNorn(ROWS_NORN, scenario, { file: "rows.norn", foundation: false })
    expect(result.ok).toBe(true)
    expect(result.failed).toBe(0)
  })

  test("till.norn enforces wallet ledger transfers, lifecycle refusals, authz, replay, and readback in a live cell", async () => {
    const tillWithSeed = `${TILL_NORN}
action open_wallet
  creates wallet as Wallet
  takes
    | balance as Wallet.balance
  set
    | wallet.balance = input.balance

action create_order
  creates order as Order
  takes
    | total as Order.total
  set
    | order.total = input.total
    | order.confirmed = false
    | order.receipt_digest = ""
    | order.status = open
`
    const scenario = {
      name: "till-live-e2e",
      org: "org_demo",
      env: "dev",
      steps: [
        {
          op: "action",
          actionId: "till.open_wallet",
          idempotencyKey: "w-buyer",
          actor: { userId: "c1", roles: ["clerk"] },
          input: { ids: { wallet: "buyer1" }, input: { balance: "250.00" } },
          expect: { assertReceipt: true },
        },
        {
          op: "action",
          actionId: "till.open_wallet",
          idempotencyKey: "w-seller",
          actor: { userId: "c1", roles: ["clerk"] },
          input: { ids: { wallet: "seller1" }, input: { balance: "10.00" } },
          expect: { assertReceipt: true },
        },
        {
          op: "action",
          actionId: "till.create_order",
          idempotencyKey: "ord-1",
          actor: { userId: "c1", roles: ["clerk"] },
          input: { ids: { order: "o1" }, input: { total: "75.50" } },
          expect: { assertReceipt: true },
        },
        {
          op: "action",
          actionId: "till.settle",
          idempotencyKey: "settle-denied",
          actor: { userId: "g1", roles: ["guest"] },
          input: { ids: { order: "o1", buyer: "buyer1", seller: "seller1" }, input: {} },
          expect: { refusalCode: "action.permission_denied" },
        },
        {
          op: "action",
          actionId: "till.settle",
          idempotencyKey: "settle-1",
          actor: { userId: "c1", roles: ["clerk"] },
          input: { ids: { order: "o1", buyer: "buyer1", seller: "seller1" }, input: {} },
          expect: { assertReceipt: true },
        },
        {
          op: "action",
          actionId: "till.settle",
          idempotencyKey: "settle-1",
          actor: { userId: "c1", roles: ["clerk"] },
          input: { ids: { order: "o1", buyer: "buyer1", seller: "seller1" }, input: {} },
          expect: { replayed: true },
        },
        {
          op: "action",
          actionId: "till.settle",
          idempotencyKey: "settle-again",
          actor: { userId: "c1", roles: ["clerk"] },
          input: { ids: { order: "o1", buyer: "buyer1", seller: "seller1" }, input: {} },
          expect: { ok: false },
        },
        {
          op: "get_object",
          type: "till.Wallet",
          id: "buyer1",
          actor: { userId: "c1", roles: ["clerk"] },
          expect: { fields: { balance: 174.5 } },
        },
        {
          op: "get_object",
          type: "till.Wallet",
          id: "seller1",
          actor: { userId: "c1", roles: ["clerk"] },
          expect: { fields: { balance: 85.5 } },
        },
      ],
    }

    const result = await testNorn(tillWithSeed, scenario, { file: "till_live.norn", foundation: true })
    expect(result.ok).toBe(true)
    expect(result.failed).toBe(0)
  })

  test("leave_demo.norn enforces allowed actor, unauthorized refusal, SoD refusal, replay, and readback", async () => {
    const scenario = {
      name: "leave-demo-e2e",
      org: "org_demo",
      env: "dev",
      steps: [
        {
          op: "action",
          actionId: "leave_demo.submit_leave",
          idempotencyKey: "sub-1",
          actor: { userId: "alice", roles: ["editor"] },
          input: {
            ids: { req: "lr-1" },
            input: {
              reference: "LR-2027-01",
              employee_name: "Alice",
              start_date: "2027-02-01",
              end_date: "2027-02-05",
              days: 5,
            },
          },
          expect: { assertReceipt: true },
        },
        {
          op: "action",
          actionId: "leave_demo.submit_leave",
          idempotencyKey: "sub-1",
          actor: { userId: "alice", roles: ["editor"] },
          input: {
            ids: { req: "lr-1" },
            input: {
              reference: "LR-2027-01",
              employee_name: "Alice",
              start_date: "2027-02-01",
              end_date: "2027-02-05",
              days: 5,
            },
          },
          expect: { replayed: true },
        },
        {
          op: "action",
          actionId: "leave_demo.approve_leave",
          idempotencyKey: "app-unauth",
          actor: { userId: "alice", roles: ["editor"] },
          input: { ids: { req: "lr-1" }, input: {} },
          expect: { refusalCode: "action.permission_denied" },
        },
        {
          op: "action",
          actionId: "leave_demo.approve_leave",
          idempotencyKey: "app-sod",
          actor: { userId: "alice", roles: ["reviewer"] },
          input: { ids: { req: "lr-1" }, input: {} },
          expect: { refusalCode: "leave_demo.same_actor" },
        },
        {
          op: "action",
          actionId: "leave_demo.approve_leave",
          idempotencyKey: "app-ok",
          actor: { userId: "bob", roles: ["reviewer"] },
          input: { ids: { req: "lr-1" }, input: {} },
          expect: { assertReceipt: true },
        },
        {
          op: "get_object",
          type: "leave_demo.LeaveRequest",
          id: "lr-1",
          actor: { userId: "bob", roles: ["reviewer"] },
          expect: {
            fields: {
              reference: "LR-2027-01",
              stage: "approved",
              created_by: "alice",
              updated_by: "bob",
            },
          },
        },
      ],
    }

    const result = await testNorn(LEAVE_NORN, scenario, { file: "leave_demo.norn", foundation: true })
    expect(result.ok).toBe(true)
    expect(result.failed).toBe(0)
  })
})
