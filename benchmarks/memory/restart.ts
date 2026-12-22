import {copyFileSync,mkdirSync,readFileSync,rmSync,writeFileSync} from "node:fs"
const [oldExe,newExe,db="none"]=process.argv.slice(2), S=import.meta.dir, d=`${S}/run-restart`; rmSync(d,{recursive:true,force:true}); mkdirSync(d); writeFileSync(`${d}/token`,"a".repeat(64),{mode:0o600})
if(db!="none")copyFileSync(db,`${d}/cell.db`)
const L=JSON.parse(process.env.LOAD!), roles=process.env.ROLES!, TYPES=process.env.TYPES!.split(",")
const start=async(exe:string,source:boolean)=>{const t=performance.now(); const c=Bun.spawn([exe,"serve","--base","foundation",...(source?["--source",process.env.SOURCE!]:[]),"--org","practice","--env","local","--data-dir",d,"--token-file",`${d}/token`,"--bind","127.0.0.1:0","--no-cache"],{stdout:"ignore",stderr:"pipe"})
 let b="",base:any; const r=c.stderr.getReader(); while(!base){const {done,value}=await r.read(); if(done){console.error(b);process.exit(1)} b+=new TextDecoder().decode(value); base=b.match(/listening on (http:\S+)/)?.[1]}
 ;(async()=>{while(!(await r.read()).done);})()
 const req=async(p:string,body?:any)=>{const x=await fetch(`${base}${p}${p.includes("?")?"&":"?"}orgId=practice&environmentId=local`,{headers:{"x-norn-dev-token":"a".repeat(64),"x-norn-actor":"owner","x-norn-roles":roles,"content-type":"application/json"},method:body?"POST":"GET",body:body&&JSON.stringify(body)}); return {s:x.status,t:await x.text()}}
 const see=async()=>{const o:any={}; for(const y of TYPES){const x=await req(`/v1/objects/${y}?limit=200`); o[y]=`${x.s} ${x.t}`} const f=await req("/v1/definitions"); const j=JSON.parse(f.t); o.definitions=`${f.s} ${j.version} ${JSON.stringify(j.receipt??null).length}`; return o}
 const write=async(tag:string,n:number)=>{let ok=0; for(let i=0;i<n;i++){const k=`${tag}${i}`; const x=await req(`/v2/actions/${L.act}`,JSON.parse(JSON.stringify({ids:L.ids,input:L.input,idempotencyKey:k}).replaceAll("$i",k))); if(x.s==200)ok++; else if(!i)console.log(tag,x.s,x.t.slice(0,300))} return ok}
 const stop=async()=>{c.kill("SIGTERM"); await c.exited}
 console.log(exe==oldExe?"old":"new","ready in",Math.round(performance.now()-t),"ms, resident",Math.round(Number(readFileSync(`/proc/${c.pid}/status`,"utf8").match(/VmRSS:\s+(\d+)/)![1])/1024),"MB")
 return {see,write,stop,req}}
const same=(a:any,b:any,w:string)=>{const strip=(s:string)=>s; const bad=Object.keys(a).filter(k=>strip(a[k])!=strip(b[k])); console.log(w,bad.length?`DIFFERENT ${bad.map(k=>`${k}\n  ${a[k].slice(0,400)}\n  ${b[k].slice(0,400)}`)}`:`same for ${Object.keys(a).length} answers, ${Object.values(a).reduce((n:any,x:any)=>n+x.length,0)} characters`); if(bad.length)process.exitCode=1}
const A=await start(oldExe,db=="none"); console.log("writes on old",await A.write("o",40)); const a=await A.see(); await A.stop()
const B=await start(newExe,false); const b=await B.see(); same(a,b,"old store on new engine:"); console.log("writes on new",await B.write("p",40)); const b2=await B.see(); await B.stop()
const C=await start(oldExe,false); const c2=await C.see(); same(b2,c2,"back on old engine:"); console.log("writes on old again",await C.write("q",40)); await C.stop(); process.exit()
