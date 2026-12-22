import { mkdirSync } from "node:fs"
const mods=8, per=2, out="dec"; mkdirSync(out,{recursive:true})
for(let m=0;m<mods;m++){ const ns=`area${m}`, I=[...Array(per).keys()], reader=m%2?`{ clerk:[], keeper:[] }`:``
let o=`import { Norn, T } from "@norn/authoring/v2"
export const ops = Norn.domain({ namespace:"${ns}", version:"1.0.0", scope:["org","environment"], access:"${ns}.floor" })
`
for(const i of I) o+=`export const Bin${i} = Norn.object(ops, { name:"Bin${i}", implements:["inventory.Location"], properties:{ opened_by:T.text({maxBytes:64}), note:T.text({maxBytes:64}), qty:T.int({lo:0,hi:1000000}), held:T.bool() } })
export const receive${i} = Norn.action(ops, { id:"receive${i}", access:"${ns}.keeper", produces:{bin:Bin${i}}, input:{who:T.text({maxBytes:64})}, decide:(ctx)=>({write:{bin:{opened_by:ctx.input.who,note:"new",qty:1,held:false}}}) })
export const count${i} = Norn.action(ops, { id:"count${i}", access:"${ns}.floor", pins:{bin:Bin${i}}, input:{qty:T.int({lo:1,hi:1000})}, decide:(ctx)=>({write:{bin:{qty:ctx.input.qty}}}) })
export const hold${i} = Norn.action(ops, { id:"hold${i}", access:"${ns}.checker", pins:{bin:Bin${i}}, input:{note:T.text({maxBytes:64})}, decide:(ctx)=>({write:{bin:{note:ctx.input.note,held:true}}}) })
`
const L=(a:string)=>`[${I.map(i=>a+i).join(",")}]`
o+=`export const floor = Norn.access(ops, { id:"floor", roles:["clerk"${m%2?',"viewer"':''}], grants:{ clerk:${L("count")} } })
export const keeper = Norn.access(ops, { id:"keeper", grants:{ keeper:${L("receive")} } })
export const checker = Norn.access(ops, { id:"checker", grants:{ checker:${L("hold")} }${m%3?`, abac:{ makerChecker:[${I.map(i=>`{ action:hold${i}, requesterField:"opened_by" }`).join(",")}] }`:""} })
`
await Bun.write(`${out}/${ns}.norn.ts`,o)}
