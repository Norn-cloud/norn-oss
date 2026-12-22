import { describe, expect, test } from "bun:test"
import type { DraftDeclaration, DraftDomain } from "../exact/studio-schema.ts"
import { domainProgram } from "./domain-source.ts"
import { checkDomains } from "./domain-source.ts"
import { checkReport, checkView, drillFilter, metricView, viewDeclarationSource, viewSentence, type ViewSpec } from "./studio-view-builder.ts"
import { readDraftViews, resultFor } from "./studio-view-preview.ts"

const amount = {kind:"decimal" as const,scale:2,lo:"0.01",hi:"1000.00",additivity:{kind:"additive" as const},currencySource:{property:"currency"}}
function domain(declarations:DraftDeclaration[] = []):DraftDomain {
  return {namespace:"store",version:"1.0.0",scope:["org","environment"],access:"store.reader",readerRoles:["store_reader"],objects:[
    {name:"Vendor",implements:["canon.Catalog"],fields:[{name:"id",type:{kind:"text",maxBytes:64}},{name:"code",type:{kind:"text",maxBytes:64}},{name:"label",type:{kind:"text",maxBytes:64}}],links:[],unique:[],ownedRows:[]},
    {name:"Order",implements:["core.Process"],fields:[{name:"label",type:{kind:"text",maxBytes:64}},{name:"amount",type:amount},
      {name:"currency",type:{kind:"enum",values:["EGP","USD"]}},{name:"placed",type:{kind:"date"}}],
      links:[{name:"vendor",target:"store.Vendor",cardinality:"one"}],unique:[],ownedRows:[]},
  ],interfaces:[],settings:[],declarations}
}
const totals:ViewSpec = {from:"Order",groupBy:["currency"],columns:[{name:"currency",measure:"value",field:"currency"},
  {name:"total",measure:"sum",field:"amount"},{name:"orders",measure:"count"}],orderBy:[{column:"currency",direction:"asc"}],limit:{default:10,max:20}}
const view = (id:string,spec:ViewSpec):DraftDeclaration => ({kind:"view",id,owner:spec.from,spec:spec as unknown as DraftDeclaration["spec"]})

describe("view declarations",() => {
  test("reads as a sentence and lowers to a native view",() => {
    const d = domain([view("totals",totals)])
    expect(viewSentence(totals)).toBe("From Order, every record, grouped by currency, showing currency, total (total amount), orders (count of records), sorted by currency, 10 rows per page, up to 20.")
    expect(viewDeclarationSource(d,d.declarations[0]!)).toBe('export const domain0_view_totals = Norn.view(domain0, { id: "totals", from: object1, groupBy: ["currency"], select: { "currency": (row) => row.currency, "total": Agg.sum("amount"), "orders": Agg.count() }, orderBy: [{"column":"currency"}], limit: {"default":10,"max":20} })')
  })
  test("follows one-to-one links and filters with the expression drawer tree",() => {
    const spec:ViewSpec = {from:"Order",where:{op:"gt",args:[{op:"ref",args:["row.amount"]},{op:"dec",args:["5.00"]}]},groupBy:[],
      columns:[{name:"label",measure:"value",field:"label"},{name:"vendor",measure:"value",field:"vendor.label"}],orderBy:[{column:"label",direction:"desc"}]}
    const d = domain([view("large",spec)])
    expect(viewDeclarationSource(d,d.declarations[0]!)).toContain('where: (row) => E.gt(row.amount,E.dec("5.00")), select: { "label": (row) => row.label, "vendor": (row) => row.vendor.label }, orderBy: [{"column":"label","direction":"desc"}]')
    expect(viewSentence(spec)).toStartWith("From Order, where (row.amount > 5.00), showing label, vendor (vendor.label)")
    expect(drillFilter(d,{...totals,where:spec.where},{currency:"EGP"})).toEqual({object:"store.Order",filter:'(row.amount > 5.00) && row.currency == "EGP"'})
  })
  test("refuses shapes the engine refuses",() => {
    const d = domain()
    const refuse = (spec:Partial<ViewSpec>,pattern:RegExp) => expect(() => checkView(d,{...totals,...spec})).toThrow(pattern)
    refuse({groupBy:["vendor"]},/stored single-value field/)
    refuse({columns:[]},/at least one column/)
    refuse({groupBy:[]},/either every record or only totals/)
    refuse({columns:[{name:"label",measure:"value",field:"label"},{name:"total",measure:"sum",field:"amount"}]},/grouped field or a total/)
    refuse({columns:[{name:"x",measure:"sum",field:"label"}]},/whole-number or decimal/)
    refuse({columns:[{name:"x",measure:"max",field:"vendor.label"}]},/stored on Order/)
    refuse({orderBy:[{column:"missing",direction:"asc"}]},/Sort by a column/)
    refuse({limit:{default:30,max:20}},/page size/)
    refuse({limit:{default:1,max:20000}},/page size/)
    refuse({from:"Missing"},/Choose an object/)
  })
  test("metrics reuse a view column and keep its currency grouping",() => {
    const d = domain([view("totals",totals),{kind:"metric",id:"spend",spec:{view:"totals",column:"total",label:"Spend",grain:"none",freshness:15}}])
    const spec = metricView(d,{view:"totals",column:"total",label:"Spend",grain:"none"})
    expect(spec.columns.map(c => c.name)).toEqual(["currency","total"])
    expect(viewDeclarationSource(d,d.declarations[1]!)).toContain('Norn.view(domain0, { id: "spend", from: object1, groupBy: ["currency"], select: { "currency": (row) => row.currency, "total": Agg.sum("amount") }')
    expect(() => metricView(d,{view:"totals",column:"currency",label:"x",grain:"none"})).toThrow(/total column/)
    expect(() => metricView(d,{view:"totals",column:"total",label:"x",grain:"month",time:"label"})).toThrow(/date or time field/)
    expect(() => metricView(d,{view:"totals",column:"total",label:"x",grain:"month",time:"placed",freshness:0})).toThrow(/freshness/)
  })
  test("report pages bind ordered widgets to views and metrics",() => {
    const d = domain([view("totals",totals),{kind:"metric",id:"spend",spec:{view:"totals",column:"total",label:"Spend",grain:"none"}}])
    const widgets = [{kind:"stat" as const,source:{kind:"metric" as const,id:"spend"},columns:["total"]},
      {kind:"chart" as const,source:{kind:"view" as const,id:"totals"},label:"currency",value:"total",columns:[]},
      {kind:"table" as const,source:{kind:"view" as const,id:"totals"},columns:[]}]
    expect(checkReport(d,{title:"Overview",widgets}).widgets.length).toBe(3)
    expect(() => checkReport(d,{title:"x",widgets:[{...widgets[1]!,value:"currency"}]})).toThrow(/whole-number or decimal/)
    expect(() => checkReport(d,{title:"x",widgets:[{...widgets[0]!,source:{kind:"metric",id:"missing"}}]})).toThrow(/not one/)
    expect(viewDeclarationSource(d,{kind:"report",id:"overview",spec:{title:"Overview",widgets}})).toBe("")
  })
  test("publishing refuses an incomplete view",() => {
    expect(() => checkDomains({domains:[domain([view("empty",{...totals,columns:[]})])],objects:[],duties:[],apps:[],assignments:[]},true)).toThrow(/at least one column/)
  })
  test("result states come from the engine read",() => {
    const d = domain()
    const shape = {kind:"chart" as const,title:"Totals",label:"currency",value:"total"}
    expect(resultFor(d,shape,totals,undefined,false,"").state).toBe("idle")
    expect(resultFor(d,shape,totals,{ok:false,code:"norn.view.refused",message:"No access"},false,"").state).toBe("refused")
    expect(resultFor(d,shape,totals,{ok:true,rows:[]},false,"").state).toBe("empty")
    const ready = resultFor(d,shape,totals,{ok:true,rows:[{currency:"EGP",total:"5.00",orders:1},{currency:"USD",total:"10.00",orders:2}]},true,"")
    expect(ready.state).toBe("stale")
    expect(ready.rows.map(r => r.share)).toEqual([0.5,1])
    expect(ready.rows[0]!.link).toBe('store.Order · row.currency == "EGP"')
  })
})

describe("draft cell preview",() => {
  test("reads real rows after sample actions",async () => {
    const d = domain([
      view("totals",totals),
      {kind:"action",id:"order_create",spec:{bindings:[{name:"order",mode:"produce",object:"Order"}],
        inputs:[{name:"label",type:{kind:"text",maxBytes:64}},{name:"amount",type:{kind:"decimal",scale:2,lo:"0.01",hi:"1000.00"}},{name:"currency",type:{kind:"enum",values:["EGP","USD"]}}],
        writes:["label","amount","currency"].map(p => ({binding:"order",property:p,expression:{op:"ref",args:["input."+p]}})),
        guards:[],links:[],ownedRows:[],timers:[],transfers:[],commands:[]}},
      {kind:"scenario",id:"sample",spec:{steps:([["o1","4.50","EGP"],["o2","5.50","EGP"],["o3","2.00","USD"]] as const).map(([id,value,currency]) => ({
        op:"action",actor:{userId:"maker",roles:["store_reader"]},actionId:"store.order_create",idempotencyKey:"k-"+id,
        input:{ids:{order:id},input:{label:"Order "+id,amount:value,currency}},expect:{assertReceipt:true}}))}},
    ])
    d.objects[1]!.fields=d.objects[1]!.fields.filter(f => f.name !== "placed")
    expect(domainProgram([d])).toContain("Agg.sum")
    const {seeded,results} = await readDraftViews({domains:[d],objects:[],duties:[{id:"store_reader",label:"Store reader"}],apps:[],assignments:[]},d,["totals"],d.declarations[2])
    expect(seeded).toBe(3)
    expect(results.get("totals")).toEqual({ok:true,rows:[{currency:"EGP",total:"10.00",orders:2},{currency:"USD",total:"2.00",orders:1}]})
  },60000)
})
