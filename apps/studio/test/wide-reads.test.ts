import { describe, expect, test } from "bun:test"
import { accessGroups, accessRisks } from "../scripts/studio-access-map.ts"
import { projectOf } from "../scripts/studio-ontology.ts"
import type { FinancePolicyReader } from "../scripts/studio-finance.ts"
import { makeDesign } from "../scripts/studio-project.ts"
import { wideReads } from "../scripts/wide-reads.ts"

const rule = (resourceType: string,roles: string[],...conditions: object[]) => ({ruleId:resourceType+roles,actions:["norn.read"],resourceType,
  allOf:[{role:{anyOf:roles}},...conditions]})
const own = (name: string) => ({resource:{name,op:"eq",value:{principalAttribute:name}}})
const policy = (...rules: object[]) => ({payload:{rules,extensions:{"norn.v2/1.0.0":{access:{}}}}})
const child = (name: string,parent: string) => ({payload:{extensions:{"norn.v2/1.0.0":{object:{name,extends:parent}}}}})

describe("roles that can see every record", () => {
  test("a plain read beside a limited one names the limited fields and roles", () => {
    expect(wideReads([policy(rule("shop.Expense",["approver","owner"]),rule("shop.Expense",["manager"],own("company"),own("branch")))])).toEqual([
      {role:"approver",type:"shop.Expense",fields:["company","branch"],limited:["manager"]},
      {role:"owner",type:"shop.Expense",fields:["company","branch"],limited:["manager"]},
    ])
  })
  test("nothing is said when no role is limited, or every role is", () => {
    expect(wideReads([policy(rule("shop.Expense",["approver"]),rule("shop.Till",["manager"],own("branch")))])).toEqual([])
    expect(wideReads([policy(rule("shop.Expense",["manager"],own("branch")))])).toEqual([])
  })
  test("limits on a parent or child type count, across policies", () => {
    expect(wideReads([child("shop.Fuel","shop.Expense"),policy(rule("shop.Fuel",["approver"])),policy(rule("shop.Expense",["manager"],own("branch")))])
      .map(item=>[item.role,item.type])).toEqual([["approver","shop.Fuel"]])
    expect(wideReads([child("shop.Fuel","shop.Expense"),policy(rule("shop.Expense",["approver"]),rule("shop.Fuel",["manager"],own("branch")))])
      .map(item=>[item.role,item.type])).toEqual([["approver","shop.Fuel"]])
  })
  test("a read with another condition is not called open, and a relation has no field name", () => {
    expect(wideReads([policy(rule("shop.Expense",["approver"],{context:{name:"channel"}}),rule("shop.Expense",["manager"],own("branch")))])).toEqual([])
    expect(wideReads([policy(rule("shop.Expense",["approver"]),rule("shop.Expense",["manager"],{rel:{role:"owner",from:"resource"}}))])[0]?.fields).toEqual([])
  })
  test("the grid says it in the cell and counts it as worth checking", () => {
    const project = projectOf([makeDesign("cash-count","Tills","Finance","tills")])
    const object = project.objects[0]!, [wide,limited] = Object.values(object.bindings) as [string,string]
    const read = (() => ({grants:{},reveal:{},declassify:{},wide:[{role:wide,type:object.source+".CashAccount",fields:["branch_id"],limited:[limited]}]})) as unknown as FinancePolicyReader
    const row = accessGroups(project,project,read,object.source,true)[0]!.rows[0]!
    expect(row.cells.find(cell=>cell.column===wide)?.every).toEqual([{role:wide,type:"Cash account",fields:["branch"],limited:[limited]}])
    expect(row.cells.find(cell=>cell.column===limited)?.every).toEqual([])
    const risk = accessRisks(project,[],read).find(item=>item.kind==="wide")
    expect([risk?.roles,risk?.row,risk?.every[0]?.fields]).toEqual([[wide],row.id,["branch"]])
  })
})
