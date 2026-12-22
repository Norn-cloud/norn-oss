const n=Number(process.argv[2]??16)
let o=`import { Norn, T } from "@norn/authoring/v2"
export const ops = Norn.domain({ namespace:"depot", version:"1.0.0", scope:["org","environment"], access:"depot.floor" })
`
for(let i=0;i<n;i++) o+=`export const Bin${i} = Norn.object(ops, { name:"Bin${i}", implements:["inventory.Location"], properties:{ label${i}:T.text({maxBytes:64}), on_hand:T.int({lo:0,hi:1000000}), reserved:T.int({lo:0,hi:1000000}), level${i}:T.int({lo:0,hi:1000000}), blocked:T.bool() }, invariants:{ reserved_within_on_hand:(b)=>b.reserved <= b.on_hand } })
export const receive${i} = Norn.action(ops, { id:"receive${i}", produces:{bin:Bin${i}}, input:{qty:T.int({lo:1,hi:1000})}, decide:(ctx)=>({write:{bin:{label${i}:"new",on_hand:ctx.input.qty,reserved:0,level${i}:ctx.input.qty,blocked:false}}}) })
export const count${i} = Norn.action(ops, { id:"count${i}", pins:{bin:Bin${i}}, input:{qty:T.int({lo:1,hi:1000})}, decide:(ctx)=>({write:{bin:{on_hand:ctx.input.qty,reserved:0}}}) })
`
o+=`export const floor = Norn.access(ops, { id:"floor", roles:["clerk"] })\n`
await Bun.write("neutral.ts",o)
