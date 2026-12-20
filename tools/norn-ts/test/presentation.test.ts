import { test } from "bun:test"
import assert from "node:assert/strict"
import { Agg, Norn, T } from "../src/v2/index.ts"

const desk = Norn.domain({namespace:"desk", version:"1.0.0", scope:["org","environment"], access:"desk.read"})
const Ticket = Norn.object(desk,{
  name:"Ticket", implements:["core.Process"],
  title:"التذاكر", description:"Support requests", titleProperty:"subject", summaryColumns:["subject","rating"],
  properties:{subject:T.text({maxBytes:80}), rating:T.int({lo:1,hi:5}), source_id:T.text({maxBytes:64})},
  fields:{rating:{label:"Satisfaction"},source_id:{technical:true}},
})

test("presentation keys refer to object properties or selected output columns", () => {
  const view = Norn.view(desk,{
    id:"score", from:Ticket, title:"Service quality", summaryColumns:["score"],
    fields:{score:{label:"Average satisfaction"}}, select:{score:Agg.avg("rating")},
  })
  assert.equal(Ticket.presentation?.title, "التذاكر")
  assert.equal(Ticket.presentation?.fields?.source_id?.technical, true)
  assert.deepEqual(view.presentation, {title:"Service quality",summaryColumns:["score"],fields:{score:{label:"Average satisfaction"}}})
  assert.deepEqual(view.select.score,{kind:"aggregate",fun:"avg",column:"rating"})
  const plain = Norn.view(desk,{id:"count",from:Ticket,select:{total:Agg.count()}})
  assert.equal(Object.hasOwn(plain, "presentation"), false)
  const detail = Norn.refusal(desk,{code:"closed",message:"This request is already closed.",payload:{days:T.int({lo:0,hi:30})}})
  assert.equal(detail.message,"This request is already closed.")
  assert.equal(detail.code,"desk.closed")
  const labels = Norn.lexicon(desk, {id:"reasons",entries:[
    {target:{kind:"refusal",code:"desk.closed"},label:{en:"Closed", ar:"مغلق"}},
  ]})
  assert.deepEqual(labels.entries[0]?.target,{kind:"refusal",code:"desk.closed"})
  assert.throws(() => Norn.lexicon({id:"desk.bad",entries:[
    {target:{kind:"refusal",code:"desk.BAD"},label:{en:"Invalid"}},
  ]}), /qualified code/)
  assert.equal(Object.hasOwn(Norn.refusal(desk,{code:"original"}), "message"), false)
})
