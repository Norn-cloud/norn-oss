import { mkdirSync } from "node:fs"
const mods=Number(process.argv[2]??20), per=Number(process.argv[3]??7), out=process.argv[4]??"big"
mkdirSync(out,{recursive:true})
for(let m=0;m<mods;m++){ const ns=`area${m}`
let o=`import { Norn, T } from "@norn/authoring/v2"
export const ops = Norn.domain({ namespace:"${ns}", version:"1.0.0", scope:["org","environment"], access:"${ns}.floor" })
`
for(let i=0;i<per;i++){
 const p=[] as string[]; for(let k=0;k<16;k++) p.push(k%4==0?`text_${k}:T.text({maxBytes:120})`:k%4==1?`count_${k}:T.int({lo:0,hi:1000000})`:k%4==2?`flag_${k}:T.bool()`:`state_${k}:T.enum(["open","held","checked","closed"])`)
 const w=[] as string[]; for(let k=0;k<16;k++) w.push(k%4==0?`text_${k}:ctx.input.note`:k%4==1?`count_${k}:ctx.input.qty`:k%4==2?`flag_${k}:false`:`state_${k}:"open"`)
 o+=`export const Bin${i} = Norn.object(ops, { name:"Bin${i}", implements:["inventory.Location"], properties:{ ${p.join(", ")}, on_hand:T.int({lo:0,hi:1000000}), reserved:T.int({lo:0,hi:1000000}) }, invariants:{ reserved_within_on_hand:(b)=>b.reserved <= b.on_hand } })
export const receive${i} = Norn.action(ops, { id:"receive${i}", access:"${ns}.keeper", produces:{bin:Bin${i}}, input:{qty:T.int({lo:1,hi:1000}),note:T.text({maxBytes:120})}, decide:(ctx)=>({write:{bin:{${w.join(",")},on_hand:ctx.input.qty,reserved:0}}}) })
export const count${i} = Norn.action(ops, { id:"count${i}", pins:{bin:Bin${i}}, input:{qty:T.int({lo:1,hi:1000})}, decide:(ctx)=>({write:{bin:{on_hand:ctx.input.qty,reserved:0}}}) })
export const hold${i} = Norn.action(ops, { id:"hold${i}", access:"${ns}.checker", pins:{bin:Bin${i}}, input:{note:T.text({maxBytes:120})}, decide:(ctx)=>({write:{bin:{text_0:ctx.input.note,state_3:"held",flag_2:true}}}) })
`}
o+=`export const floor = Norn.access(ops, { id:"floor", roles:["clerk"] })
export const keeper = Norn.access(ops, { id:"keeper", roles:["clerk","keeper"] })
export const checker = Norn.access(ops, { id:"checker", roles:["clerk","checker"] })
`
await Bun.write(`${out}/${ns}.norn.ts`,o)}
