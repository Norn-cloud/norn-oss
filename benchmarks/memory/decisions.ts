import {mkdirSync,rmSync,writeFileSync} from "node:fs"
const [exe,label]=process.argv.slice(2), S=import.meta.dir, d=`${S}/run-dec-${label}`; rmSync(d,{recursive:true,force:true}); mkdirSync(d); writeFileSync(`${d}/token`,"a".repeat(64),{mode:0o600})
const c=Bun.spawn([exe,"serve","--base","foundation","--source",`${S}/dec`,"--org","practice","--env","local","--data-dir",d,"--token-file",`${d}/token`,"--bind","127.0.0.1:0","--no-cache"],{stdout:"ignore",stderr:"pipe"})
process.on("exit",()=>{try{c.kill(9)}catch{}})
let b="",base:any; const r=c.stderr.getReader(); while(!base){const {done,value}=await r.read(); if(done){console.error(b);process.exit(1)} b+=new TextDecoder().decode(value); base=b.match(/listening on (http:\S+)/)?.[1]}
;(async()=>{while(!(await r.read()).done);})()
const req=async(user:string,roles:string,p:string,body?:any)=>{const x=await fetch(`${base}${p}${p.includes("?")?"&":"?"}orgId=practice&environmentId=local`,{headers:{"x-norn-dev-token":"a".repeat(64),"x-norn-actor":user,"x-norn-roles":roles,"content-type":"application/json"},method:body?"POST":"GET",body:body&&JSON.stringify(body)}); let j:any; try{j=await x.json()}catch{} return {s:x.status,j}}
const out:string[]=[], ROLES=["nobody","clerk","viewer","keeper","checker","clerk,keeper","clerk,checker","clerk,keeper,checker","keeper,checker","owner,admin"]
const tag=(x:any)=>`${x.s} ${x.j?.ok??""} ${x.j?.code??x.j?.error?.code??x.j?.refusal?.code??""} ${x.j?.rows?.length??x.j?.items?.length??x.j?.objects?.length??""}`
let k=0
for(let m=0;m<8;m++)for(let i=0;i<2;i++){const ns=`area${m}`
 for(const who of ["alice","bob"]){const x=await req("root","clerk,keeper,checker",`/v2/actions/${ns}.receive${i}`,{ids:{bin:who},input:{who},idempotencyKey:`k${k++}`}); out.push(`seed ${ns}.${i}.${who} ${tag(x)}`); if(!m&&!i&&who=="alice")console.error(JSON.stringify(x).slice(0,400))}
 for(const roles of ROLES)for(const user of ["alice","bob","carol"]){
  const go=async(a:string,ids:any,input:any)=>out.push(`${ns}.${a}${i} ${user} [${roles}] on ${ids.bin}: ${tag(await req(user,roles,`/v2/actions/${ns}.${a}${i}`,{ids,input,idempotencyKey:`k${k++}`}))}`)
  await go("receive",{bin:`n${k}`},{who:user}); for(const t of ["alice","bob"]){await go("count",{bin:t},{qty:3}); await go("hold",{bin:t},{note:"x"})}
  const l=await req(user,roles,`/v1/objects/${ns}.Bin${i}?limit=200`); out.push(`list ${ns}.Bin${i} ${user} [${roles}] ${tag(l)}`)
  const g=await req(user,roles,`/v1/objects/${ns}.Bin${i}/alice`); out.push(`get ${ns}.Bin${i} ${user} [${roles}] ${tag(g)}`)
 }}
writeFileSync(`${S}/decisions-${label}.txt`,out.join("\n")+"\n"); const h:any={}; for(const l of out){const t=l.replace(/^(\S+?)\d* .*?[\]:] ?/,"$1 ").replace(/area\d\./,"").replace(/ n\d+:/,""); h[t]=(h[t]??0)+1}; console.log(out.length,"decisions"); console.log(h)
process.exit(0)
