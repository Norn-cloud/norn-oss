import {readFileSync,writeFileSync,mkdirSync,rmSync,copyFileSync,readdirSync} from "node:fs"
import {spawnSync} from "node:child_process"
const [exe,label,db,mode="plain"]=process.argv.slice(2)
const S=import.meta.dir, d=`${S}/run-${label}`; rmSync(d,{recursive:true,force:true}); mkdirSync(d); if(db!="none")for(const x of ["","-wal"])try{copyFileSync(db+x,`${d}/cell.db${x}`)}catch(e){if(!x)throw e}
const N=Number(process.env.PUBLISH??10), W=Number(process.env.WRITES??128)
writeFileSync(`${d}/token`,"a".repeat(64),{mode:0o600})
spawnSync("mkfifo",[`${d}/ctl.in`,`${d}/ctl.out`])
const shim=process.env.NOSHIM?(process.env.PRE?{LD_PRELOAD:process.env.PRE}:{}):{LD_PRELOAD:process.env.SHIM??`${S}/shim.so`,MEMCTL:`${d}/ctl`}
const t0=performance.now()
const c=Bun.spawn([exe,"serve","--base","foundation",...(process.env.SOURCE?["--source",process.env.SOURCE]:[]),"--org","practice","--env","local","--data-dir",d,"--token-file",`${d}/token`,"--bind","127.0.0.1:0","--no-cache"],{env:{...process.env,...shim},stdout:"inherit",stderr:"pipe"})
process.on("exit",()=>{try{c.kill(9)}catch{}})
let b="",base:any; const r=c.stderr.getReader(); while(!base){const {done,value}=await r.read(); if(done){console.error(b,"exit",await c.exited);process.exit(1)} b+=new TextDecoder().decode(value); base=b.match(/listening on (http:\S+)/)?.[1]}
;(async()=>{while(1){const {done,value}=await r.read(); if(done)break; writeFileSync(`${d}/err`,value,{flag:"a"})}})()
const ready=performance.now()-t0
const Q="orgId=practice&environmentId=local"
const H={"x-norn-dev-token":"a".repeat(64),"x-norn-actor":"owner","x-norn-roles":process.env.ROLES??"member,owner,admin,operator,buyer,planner","content-type":"application/json"}
const req=async(p:string,body?:any)=>{const t=performance.now(); const x=await fetch(base+p+(p.includes("?")?"&":"?")+Q,{headers:H,method:body?"POST":"GET",body:body&&(typeof body=="string"?body:JSON.stringify(body))}); const s=await x.text(); return {ms:performance.now()-t,status:x.status,s}}
const MB=(k:number)=>Math.round(k/1024*10)/10
const ctl=async(m:string)=>{if(process.env.NOSHIM)return null; writeFileSync(`${d}/ctl.in`,m); return JSON.parse(readFileSync(`${d}/ctl.out`,"utf8"))}
const rows:any[]=[]
const st=async(step:string,ms?:number)=>{const s=readFileSync(`/proc/${c.pid}/status`,"utf8"); const g=(k:string)=>MB(Number(s.match(new RegExp(k+":\\s+(\\d+)"))![1])); const rss=g("VmRSS"),peak=g("VmHWM"),anon=g("RssAnon"); writeFileSync(`/proc/${c.pid}/clear_refs`,"5"); const i=await ctl("i"); rows.push({step,rss,anon,peak,used:i&&MB((i.used+i.mmap)/1024),held:i&&MB((i.arena+i.mmap)/1024),ms:ms&&Math.round(ms)})}
await st("start"); 
const defs=await req("/v1/definitions"); await st("definitions",defs.ms)
if(defs.status!=200){console.log(defs.status,defs.s.slice(0,600));process.exit(1)}
if(mode=="dump"){writeFileSync(`${S}/defs.json`,defs.s);console.log(rows,defs.s.length);process.exit(0)}
const J=JSON.parse(defs.s); const all=(J.artifacts??J.definitions??J) as any[]
const mine=process.env.ARTIFACTS?JSON.parse(readFileSync(process.env.ARTIFACTS,"utf8")):all.filter((x:any)=>new RegExp(process.env.NS??'^(planning|staffing|supply)\\.').test(x.artifactId))
let v=J.version??J.definitionsVersion
if(process.env.CPUPUB)await ctl('r')
const perf=process.env.PERF?Bun.spawn(["sudo","perf","record","-q","-F","997","--call-graph","fp","-m","64M","-p",String(c.pid),"-o",`${S}/perf.data`],{stdout:"inherit",stderr:"inherit"}):null; if(perf)await Bun.sleep(1500)
for(let i=0;i<N;i++){
  const set=structuredClone(mine); const x=set.find((q:any)=>q.kind=="entity"&&q.payload.objectType)!; x.payload.objectType.description=`Edited in run ${i} ${label}`
  const p=await req("/v1/cell/definitions:plan",{artifacts:set}); if(p.status!=200){console.log("plan",p.status,p.s.slice(0,1500));process.exit(1)}
  if(i==0) await st("plan 1",p.ms)
  const a=await req("/v1/cell/definitions:apply",{artifacts:set,expectedVersion:JSON.parse(p.s).baseVersion}); if(a.status!=200){console.log("apply",a.status,a.s.slice(0,900));process.exit(1)}
  await st("publish "+(i+1),p.ms+a.ms)
}
if(perf){spawnSync("sudo",["kill","-INT",String(perf.pid)]);await perf.exited;console.table(rows);c.kill(9);process.exit(0)}
const med=(a:number[])=>{a.sort((x,y)=>x-y);return [a[a.length>>1],a[Math.floor(a.length*.95)]].map(x=>Math.round(x*100)/100)}
if(process.env.CPUPUB){await ctl('d');copyFileSync(`${d}/ctl.prof`,`${S}/${label}.prof`);console.table(rows);c.kill(9);process.exit(0)}
await Bun.sleep(10000); await st("10 s later")
const LOAD=process.env.LOAD; const lat:any={}
const drive=async(name:string,k:number,total:number,f:(i:number)=>Promise<any>)=>{const t:number[]=[];let i=0;await Promise.all(Array.from({length:k},async()=>{while(i<total){const j=i++;const x=await f(j);if(x.status!=200||x.s.includes('"ok":false')){console.log(name,x.status,x.s.slice(0,400));process.exit(1)}t.push(x.ms)}}));lat[name]=med(t);await st(name)}
if(LOAD){const L=JSON.parse(LOAD); const wr=(p:string)=>(i:number)=>req("/v2/actions/"+L.act,JSON.stringify({ids:L.ids,input:L.input,idempotencyKey:p+"-$i"}).replaceAll("$i",p+i)); const rdf=(_:number)=>req(L.read)
await drive("writes x1",1,L.n,wr("a"));if(process.env.CPU)await ctl("r");await drive("reads x1",1,L.n,rdf);if(process.env.CPU){await ctl("d");copyFileSync(`${d}/ctl.prof`,`${S}/${label}.prof`);console.log(JSON.stringify(lat));c.kill(9);process.exit(0)}await drive("reads x8",8,L.n*2,rdf);await drive("writes x8",8,L.n,wr("b"));await Bun.sleep(3000);await st("settled")}
const rd=[] as number[]; if(!LOAD) for(let i=0;i<W;i++){const x=await req("/v1/objects/staffing.Visit?limit=50"); if(x.status!=200){console.log(x.status,x.s.slice(0,300));break}; rd.push(x.ms)}
await st("reads")
if(process.env.WRITE){const [act,ids,input]=JSON.parse(process.env.WRITE); const w=[] as number[]; for(let i=0;i<W;i++){const x=await req("/v2/actions/"+act,JSON.stringify({ids,input,idempotencyKey:`w-${i}`}).replaceAll("$i",String(i))); if(x.status!=200||!JSON.parse(x.s).ok){console.log("write",x.status,x.s.slice(0,500));break}; w.push(x.ms)} await st("writes"); console.log("writes ms p50,p95",med(w))}
if(process.env.MANY){const L=JSON.parse(LOAD!);await drive("many writes",4,Number(process.env.MANY),(i:number)=>req("/v2/actions/"+L.act,JSON.stringify({ids:L.ids,input:L.input,idempotencyKey:"m-$i"}).replaceAll("$i","m"+i)));for(let r=0;r<3;r++)await drive("reads after "+r,8,2000,()=>req(L.read));await Bun.sleep(10000);await st("10 s later")}
if(process.env.DUMP){await ctl("d");copyFileSync(`${d}/ctl.prof`,`${S}/${label}.prof`)}
if(process.env.TRIM){const i=await ctl("t"); await st("trimmed")}
console.table(rows); console.log("ready ms",Math.round(ready),"list read ms p50,p95",med(rd),"threads",readdirSync(`/proc/${c.pid}/task`).length)
writeFileSync(`${S}/out-${label}.json`,JSON.stringify({rows,lat,ready}));if(LOAD)console.log(JSON.stringify(lat)); c.kill("SIGTERM"); await c.exited; if(process.env.KEEP){for(const x of ["","-wal"])try{copyFileSync(`${d}/cell.db${x}`,process.env.KEEP+x)}catch(e){if(!x)throw e};console.log("kept",readdirSync(d).join(" "))} rmSync(d,{recursive:true,force:true}); process.exit(0)
