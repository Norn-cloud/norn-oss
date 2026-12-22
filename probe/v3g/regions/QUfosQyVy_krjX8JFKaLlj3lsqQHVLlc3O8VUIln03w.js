export default function(regionScript,regionLibrary){const $l=regionLibrary({get $baseTexts(){return $baseTexts},get $group(){return $group},get $modReady(){return $modReady},get $texts(){return $texts},get acceptedScope(){return acceptedScope},set acceptedScope($v){acceptedScope=$v},get bindingCache(){return bindingCache},get bindingVersions(){return bindingVersions},set bindingVersions($v){bindingVersions=$v},get book(){return book},get complete(){return complete},get controlOffers(){return controlOffers},get deriveCache(){return deriveCache},get focusObserver(){return focusObserver},get generation(){return generation},j12,j1224,j13,j58,j877,get mutations(){return mutations},get nav(){return nav},set nav($v){nav=$v},get navigation(){return navigation},get owner(){return owner},get paramNames(){return paramNames},get platformAttempted(){return platformAttempted},get platformCapability(){return platformCapability},get platformEntry(){return platformEntry},get platformIndices(){return platformIndices},get platformLatest(){return platformLatest},get platformRows(){return platformRows},get r(){return r},get refAttrs(){return refAttrs},get refSelector(){return refSelector},get regionCache(){return regionCache},get resources(){return resources},get routeAddress(){return routeAddress},get routeLocals(){return routeLocals},set routeLocals($v){routeLocals=$v},get routeRows(){return routeRows},get routeScope(){return routeScope},get routeScrollObserver(){return routeScrollObserver},get routeSeen(){return routeSeen},set routeSeen($v){routeSeen=$v},get routeTabIndex(){return routeTabIndex},get session(){return session},get sources(){return sources}}),{$array,$record,$scalar,adopt,cacheTrack,controlEnd,controlRead,controlRun,current,d0,d1,d48,deliver,equal,historyEntry,j0,j1,j10,j11,j1101,j1197,j1223,j2,j3,j4,j5,j56,j876,j879,kept,mountedReferences,platformChanged,platformFirst,platformPageHide,platformPageShow,platformRetire,refNames,refreshFocusRecords,refreshFocusTree,requests,routeBlur,routeCapture,routeMove,routePop,routeRestore,routeScrollRestore,routeShape,routeTab,routeTarget,routeTop,routeURL,scopeKey,scopeNew,scrollCancel,stamp,turn,view,write}=$l;

const $group=Intl.NumberFormat('en-US').format;;const r=regionScript.parentElement;addEventListener('pageshow',e=>{if($l.hidden||e.persisted||performance.getEntriesByType('navigation')[0]?.type!=='back_forward')return;const active=document.activeElement,pending=[];let last;for(const n of r.querySelectorAll('input,select'))if(n._control){const p=controlRead(n);if((p.checked??p.value)!==(n.model)){const item=[n,p];if(n===active)last=item;else pending.push(item);}}if(last)pending.push(last);for(const [n,p] of pending){if(n._input)controlRun(n,{type:'input',stopPropagation(){}},n._input,p);if(n._change)controlRun(n,{type:'change',stopPropagation(){}},n._change,p);}});const controlOffers=r._controlOffers??=new Set();addEventListener('pagehide',e=>{if(!$l.hidden&&e.persisted)for(const n of controlOffers){controlEnd(n);}});const deriveCache=cacheTrack(new Map());

function j12(_,k,env){const items=env.at(-2);const indices=env.at(-1);return {tag:'h1',key:'n9'+k,attrs:{'data-exact-layout':'h',style:"font-size:1.0625rem;font-weight:500;font-family:\"Manrope\",\"Cairo\",\"Noto Sans Arabic\",\"Geeza Pro\",\"Segoe UI\",system-ui,sans-serif;line-height:1.2;"},text:"Choose a sample person"}}function j13(_,k,env){const items=env.at(-2);const indices=env.at(-1);return {tag:'div',key:'n10'+k,attrs:{...{},style:"font-size:0.8125rem;font-weight:400;font-family:\"Geist\",\"Cairo\",\"Noto Sans Arabic\",\"Geeza Pro\",\"Segoe UI\",system-ui,sans-serif;line-height:1.45;color:light-dark(#5d6470ff, #a7afbcff);"},text:"Use sample records only. Switch people in Settings to try another part of the workflow."}}function j57(_,k,env){const items=env.at(-2);const indices=env.at(-1);return {tag:'div',key:'n3'+k,attrs:{style:"width:510px;min-width:0px;max-width:100%;flex-direction:column;flex-shrink:0;display:flex;box-sizing:border-box;overflow-x:hidden;overflow-y:hidden;border-top-width:1px;border-right-width:1px;border-bottom-width:1px;border-left-width:1px;background-color:light-dark(#ffffffff, #151618ff);border-radius:16px;border-top-color:light-dark(#e1e4e9ff, #2b2d32ff);border-right-color:light-dark(#e1e4e9ff, #2b2d32ff);border-bottom-color:light-dark(#e1e4e9ff, #2b2d32ff);border-left-color:light-dark(#e1e4e9ff, #2b2d32ff);box-shadow:0px 1px 2px 0px light-dark(#0000000d, #0000004d), 0px 12px 28px -10px light-dark(#0000001f, #0000008c);border-top-style:solid;border-right-style:solid;border-bottom-style:solid;border-left-style:solid;"+kept("binding:47",k,[resources[2].value?.[0],items,indices],j2)+kept("binding:48",k,[resources[2].value?.[0],items,indices],j3)+kept("binding:49",k,[resources[2].value?.[0],items,indices],j4)+kept("binding:50",k,[resources[2].value?.[0],items,indices],j5)+kept("binding:45",k,[resources[2].value?.[0],items,indices],j0)+kept("binding:46",k,[resources[2].value?.[0],items,indices],j1)},children:[kept('n4',k,[items,indices],j11),...(true?j56(k,[undefined,...items],[undefined,...indices]):j10(k,[undefined,...items],[undefined,...indices]))]}}function j58(_,k,env){const items=env.at(-2);const indices=env.at(-1);return {tag:'div',key:'n2'+k,attrs:{style:"min-height:100%;padding:18px;flex-direction:column;justify-content:center;align-items:center;display:flex;box-sizing:border-box;"},children:[kept('n3',k,[mutations[0].pending,resources[2].value,items,indices],j57)]}}function j877(_,k,env){const items=env.at(-2);const indices=env.at(-1);return {tag:'div',key:'n129'+k,attrs:{'data-testid':"page",class:'e2t'},children:[...((!equal(resources[0].value[10],""))?j876(k,[undefined,...items],[undefined,...indices]):j10(k,[undefined,...items],[undefined,...indices]))]}}function j1198(_,k,env){const items=env.at(-2);const indices=env.at(-1);return {tag:'div',key:'n38'+k,attrs:{class:'e2f'},children:[...((!false)?j1101(k,[undefined,...items],[undefined,...indices]):j10(k,[undefined,...items],[undefined,...indices])),kept('n127',k,[bindingVersions[11],bindingVersions[12],bindingVersions[13],bindingVersions[14],bindingVersions[15],bindingVersions[16],bindingVersions[17],bindingVersions[18],bindingVersions[19],bindingVersions[20],bindingVersions[24],bindingVersions[25],bindingVersions[27],bindingVersions[28],bindingVersions[29],bindingVersions[30],bindingVersions[31],bindingVersions[33],bindingVersions[34],bindingVersions[35],bindingVersions[37],bindingVersions[39],bindingVersions[41],bindingVersions[6],bindingVersions[7],nav,resources[0].value,resources[1].value,resources[2].value,resources[3].value,$l.s0,$l.s1,$l.s2,$l.s3,$l.s4,$l.s5,items,indices],j879),...((d48(k,items,indices)?(!false):d48(k,items,indices))?j1197(k,[undefined,...items],[undefined,...indices]):j10(k,[undefined,...items],[undefined,...indices]))]}}function j1224(_,k,env){const items=env.at(-2);const indices=env.at(-1);return {tag:'div',key:'n37'+k,attrs:{class:'e29'},children:[kept('n38',k,[bindingVersions[10],bindingVersions[11],bindingVersions[12],bindingVersions[13],bindingVersions[14],bindingVersions[15],bindingVersions[16],bindingVersions[17],bindingVersions[18],bindingVersions[19],bindingVersions[20],bindingVersions[24],bindingVersions[25],bindingVersions[27],bindingVersions[28],bindingVersions[29],bindingVersions[30],bindingVersions[31],bindingVersions[33],bindingVersions[34],bindingVersions[35],bindingVersions[37],bindingVersions[39],bindingVersions[41],bindingVersions[43],bindingVersions[6],bindingVersions[7],bindingVersions[8],bindingVersions[9],nav,resources[0].value,resources[1].value,resources[2].value,resources[3].value,$l.s0,$l.s1,$l.s2,$l.s3,$l.s4,$l.s45,$l.s5,items,indices],j1198),...(((d1('')?(!false):d1(''))&&(!d48(k,items,indices)))?j1223(k,[undefined,...items],[undefined,...indices]):j10(k,[undefined,...items],[undefined,...indices]))]}}regionScript.remove();const {routeRows,paramNames}={"paramNames":["page","id"],"routeRows":[{"name":"home","parent":null,"parts":[]},{"name":"work","parent":0,"parts":["operations",":page"]},{"name":"order","parent":0,"parts":["orders",":id"]},{"name":"signin","parent":0,"parts":["signin"]}]};const routeTabIndex=Object.create(null);for(let i=0,n=0;i<routeRows.length;i++)if(!routeRows[i].notfound&&routeRows[i].parent===null)routeTabIndex[routeRows[i].name]=n++;let nav=routeShape({tabs:[],tab:'',next:0});const navigation=globalThis.navigation||{currentEntry:{key:'0',index:0,getState:()=>history.state},entries(){return[this.currentEntry]},updateCurrentEntry(o){history.replaceState(o.state,'')},addEventListener(t,f){t=='currententrychange'&&addEventListener('popstate',()=>f({navigationType:'traverse'}))},removeEventListener(){},traverseTo(){}};const start=current(),routeScope=start.scope||scopeKey+crypto.randomUUID(),routeAddress=()=>location.pathname+location.search;try{const d=routeURL(routeAddress(),true),router=start.router;const I=Number.isSafeInteger,Q=new Set();if(router&&I(router.next)&&router.next>=0&&router.next<9007199254740991&&(Array.isArray(router.tabs)&&router.tabs.map(t=>t?.[1])||[]).every(s=>Array.isArray(s)&&s.length&&s.every(e=>Array.isArray(e)&&I(e[0])&&e[0]>=0&&e[0]<router.next&&!Q.has(e[0])&&Q.add(e[0])))&&Q.size&&routeTab(router.tabs,router.tab)?.[1]?.at(-1)?.[2]===d.url)nav=routeShape(router);if(start.scope){const at=historyEntry().index;for(const entry of navigation.entries()){const state=entry.index===at?start:entry.getState();if(state?.scope===routeScope&&state.router?.next>nav.next){nav.next=state.router.next;}}}if(!nav.stack.length)nav=routeMove('open',nav,d.url,d);}catch(refusal){r.textContent=JSON.stringify(refusal);return;}const routeScrollObserver=new MutationObserver(()=>{if($l.routeScrollWaiting===historyEntry().key)routeScrollRestore(true);});for(const type of ['wheel','touchmove','pointerdown','keydown'])addEventListener(type,scrollCancel,{capture:true,passive:true});r.addEventListener('load',()=>{if($l.routeScrollWaiting)routeScrollRestore(true);},true);addEventListener('pagehide',()=>historyEntry().getState()?.scope===routeScope&&routeCapture());navigation.addEventListener('navigate',routeCapture);navigation.addEventListener('currententrychange',turn.receive=({navigationType,from})=>{if($l.writing){$l.writing=false;return;}$l.record=null;if(navigationType!=='traverse'){if(!$l.publishing&&navigationType)$l.pending=null;return;}const key=historyEntry().key,request=requests.get(key),active=request===$l.pending;if(request){requests.delete(key);if(active)$l.pending=null;const top=routeTop(),target=active&&top!==request.visit&&routeTarget(top);if(target){routePop(target);return;}const url=top[2]!==routeAddress()&&top[2];if(url&&!active){$l.publishing++;try{stamp(url,nav.tabs.some(([,stack])=>stack.some(e=>e===request.visit)));}finally{$l.publishing--;}if(from===$l.entry)$l.entry=historyEntry();return;}stamp(url,false,true);}else{requests.clear();$l.pending=null;$l.traversing=true;try{if(turn(()=>{nav=routeMove('go',nav,routeAddress(),undefined,current().router);})==='Deferred')return;}finally{$l.traversing=false;}if(historyEntry().key!==routeBlur.restore)return;}routeRestore();});addEventListener('pageshow',({persisted})=>{if(persisted){$l.record=null;$l.pending=null;requests.clear();routeScrollRestore(true);}});const $baseTexts=JSON.parse("{\"Go to {name}\":\"Go to {name}\",\"Open {name}\":\"Open {name}\",\"Return to {name}\":\"Return to {name}\",\"{count} open\":\"{count} open\"}"),$texts={["en"]:$baseTexts};const sources=[],resources=[{appEsm:"orderBook",value:[[],"","",false,false,"",false,[],[],[],"",0.0,[[],false],["","","","",0.0,0.0,0.0,0.0,0.0,0.0,false,"",[],[],[]],"",[],0.0,[],[[],false],"",[]],pending:false,failed:false,failure:null,active:null,args:()=>[],lastKey:null,seq:0,gate:()=>true,decode:v=>$record(v,[["columns",v=>$array(v).map(v=>$record(v,[["id",v=>$scalar(v,'string'),false],["label",v=>$scalar(v,'string'),false],["note",v=>$scalar(v,'string'),false],["kind",v=>$scalar(v,'string'),false],["width",v=>$scalar(v,'number'),false],["numeric",v=>$scalar(v,'boolean'),false],["sortable",v=>$scalar(v,'boolean'),false],["sort",v=>$scalar(v,'string'),false],["press",v=>$scalar(v,'boolean'),false]])),false],["currency",v=>$scalar(v,'string'),false],["pin",v=>$scalar(v,'string'),false],["details",v=>$scalar(v,'boolean'),false],["local",v=>$scalar(v,'boolean'),false],["range",v=>$scalar(v,'string'),false],["connected",v=>$scalar(v,'boolean'),false],["overview",v=>$array(v).map(v=>$record(v,[["ticket",v=>$scalar(v,'string'),false],["page",v=>$record(v,[["owner",v=>$scalar(v,'string'),false],["short",v=>$scalar(v,'string'),false],["tone",v=>$scalar(v,'string'),false],["id",v=>$scalar(v,'string'),false],["label",v=>$scalar(v,'string'),false],["icon",v=>$scalar(v,'string'),false]]),false],["drawer",v=>$scalar(v,'boolean'),false],["id",v=>$scalar(v,'string'),false],["title",v=>$scalar(v,'string'),false],["revision",v=>$scalar(v,'number'),false],["bands",v=>$array(v).map(v=>$record(v,[["id",v=>$scalar(v,'string'),false],["blocks",v=>$array(v).map(v=>$record(v,[["id",v=>$scalar(v,'string'),false],["kind",v=>$scalar(v,'string'),false],["text",v=>$scalar(v,'string'),false],["tiles",v=>$array(v).map(v=>$record(v,[["id",v=>$scalar(v,'string'),false],["tone",v=>$scalar(v,'string'),false]])),false]])),false]])),false]])),false],["metrics",v=>$array(v).map(v=>$record(v,[["share",v=>$scalar(v,'number'),false],["id",v=>$scalar(v,'string'),false],["label",v=>$scalar(v,'string'),false],["value",v=>$scalar(v,'string'),false],["tone",v=>$scalar(v,'string'),false]])),false],["pins",v=>$array(v).map(v=>$record(v,[["pageIds",v=>$array(v).map(v=>$scalar(v,'string')),false],["pages",v=>$array(v).map(v=>$record(v,[["owner",v=>$scalar(v,'string'),false],["short",v=>$scalar(v,'string'),false],["tone",v=>$scalar(v,'string'),false],["id",v=>$scalar(v,'string'),false],["label",v=>$scalar(v,'string'),false],["icon",v=>$scalar(v,'string'),false]])),false],["caption",v=>$scalar(v,'string'),false],["marks",v=>$array(v).map(v=>$record(v,[["id",v=>$scalar(v,'string'),false],["height",v=>$scalar(v,'number'),false]])),false],["id",v=>$scalar(v,'string'),false],["label",v=>$scalar(v,'string'),false],["icon",v=>$scalar(v,'string'),false],["tone",v=>$scalar(v,'string'),false],["home",v=>$scalar(v,'string'),false],["badge",v=>$scalar(v,'string'),false]])),false],["title",v=>$scalar(v,'string'),false],["previewRows",v=>$scalar(v,'number'),false],["scopes",v=>$record(v,[["items",v=>$array(v).map(v=>$record(v,[["owner",v=>$scalar(v,'string'),false],["short",v=>$scalar(v,'string'),false],["tone",v=>$scalar(v,'string'),false],["id",v=>$scalar(v,'string'),false],["label",v=>$scalar(v,'string'),false],["icon",v=>$scalar(v,'string'),false]])),false],["pills",v=>$scalar(v,'boolean'),false]]),false],["chart",v=>$record(v,[["kind",v=>$scalar(v,'string'),false],["state",v=>$scalar(v,'string'),false],["unit",v=>$scalar(v,'string'),false],["summary",v=>$scalar(v,'string'),false],["low",v=>$scalar(v,'number'),false],["high",v=>$scalar(v,'number'),false],["gutter",v=>$scalar(v,'number'),false],["everyWide",v=>$scalar(v,'number'),false],["everyMid",v=>$scalar(v,'number'),false],["everyNarrow",v=>$scalar(v,'number'),false],["lined",v=>$scalar(v,'boolean'),false],["group",v=>$scalar(v,'string'),false],["series",v=>$array(v).map(v=>$record(v,[["id",v=>$scalar(v,'string'),false],["label",v=>$scalar(v,'string'),false],["tone",v=>$scalar(v,'string'),false],["hollow",v=>$scalar(v,'boolean'),false],["under",v=>$scalar(v,'string'),false],["steep",v=>$scalar(v,'string'),false],["over",v=>$scalar(v,'string'),false],["area",v=>$scalar(v,'string'),false]])),false],["points",v=>$array(v).map(v=>$record(v,[["id",v=>$scalar(v,'string'),false],["label",v=>$scalar(v,'string'),false],["total",v=>$scalar(v,'string'),false],["values",v=>$array(v).map(v=>$record(v,[["id",v=>$scalar(v,'string'),false],["series",v=>$scalar(v,'string'),false],["tone",v=>$scalar(v,'string'),false],["value",v=>$scalar(v,'number'),false],["base",v=>$scalar(v,'number'),false],["shown",v=>$scalar(v,'string'),false],["present",v=>$scalar(v,'boolean'),false],["lone",v=>$scalar(v,'boolean'),false],["top",v=>$scalar(v,'boolean'),false],["hollow",v=>$scalar(v,'boolean'),false],["x",v=>$scalar(v,'number'),false],["w",v=>$scalar(v,'number'),false],["y",v=>$scalar(v,'number'),false],["h",v=>$scalar(v,'number'),false],["cap",v=>$scalar(v,'number'),false],["foot",v=>$scalar(v,'number'),false],["edge",v=>$scalar(v,'string'),false]])),false]])),false],["ticks",v=>$array(v).map(v=>$record(v,[["value",v=>$scalar(v,'number'),false],["label",v=>$scalar(v,'string'),false],["y",v=>$scalar(v,'number'),false],["zero",v=>$scalar(v,'boolean'),false]])),false]]),false],["id",v=>$scalar(v,'string'),false],["spaces",v=>$array(v).map(v=>$record(v,[["owner",v=>$scalar(v,'string'),false],["short",v=>$scalar(v,'string'),false],["tone",v=>$scalar(v,'string'),false],["id",v=>$scalar(v,'string'),false],["label",v=>$scalar(v,'string'),false],["icon",v=>$scalar(v,'string'),false]])),false],["share",v=>$scalar(v,'number'),false],["pages",v=>$array(v).map(v=>$record(v,[["owner",v=>$scalar(v,'string'),false],["short",v=>$scalar(v,'string'),false],["tone",v=>$scalar(v,'string'),false],["id",v=>$scalar(v,'string'),false],["label",v=>$scalar(v,'string'),false],["icon",v=>$scalar(v,'string'),false]])),false],["layouts",v=>$record(v,[["items",v=>$array(v).map(v=>$record(v,[["owner",v=>$scalar(v,'string'),false],["short",v=>$scalar(v,'string'),false],["tone",v=>$scalar(v,'string'),false],["id",v=>$scalar(v,'string'),false],["label",v=>$scalar(v,'string'),false],["icon",v=>$scalar(v,'string'),false]])),false],["pills",v=>$scalar(v,'boolean'),false]]),false],["open",v=>$scalar(v,'string'),false],["rows",v=>$array(v).map(v=>$record(v,[["cells",v=>$array(v).map(v=>$record(v,[["id",v=>$scalar(v,'string'),false],["label",v=>$scalar(v,'string'),false],["kind",v=>$scalar(v,'string'),false],["text",v=>$scalar(v,'string'),false],["full",v=>$scalar(v,'string'),false],["note",v=>$scalar(v,'string'),false],["tone",v=>$scalar(v,'string'),false],["icon",v=>$scalar(v,'string'),false],["ref",v=>$scalar(v,'string'),false],["width",v=>$scalar(v,'number'),false],["numeric",v=>$scalar(v,'boolean'),false],["value",v=>$scalar(v,'string'),false],["editor",v=>$scalar(v,'string'),false],["options",v=>$array(v).map(v=>$record(v,[["value",v=>$scalar(v,'string'),false],["label",v=>$scalar(v,'string'),false]])),false],["mark",v=>$scalar(v,'string'),false],["disabled",v=>$scalar(v,'boolean'),false],["reason",v=>$scalar(v,'string'),false]])),false],["ranks",v=>$array(v).map(v=>$scalar(v,'number')),false],["reported",v=>$scalar(v,'string'),false],["reference",v=>$scalar(v,'string'),false],["canReview",v=>$scalar(v,'boolean'),false],["version",v=>$scalar(v,'number'),false],["flagged",v=>$scalar(v,'boolean'),false],["initials",v=>$scalar(v,'string'),false],["id",v=>$scalar(v,'string'),false],["customer",v=>$scalar(v,'string'),false],["day",v=>$scalar(v,'string'),false],["receivedShare",v=>$scalar(v,'number'),false],["amount",v=>$scalar(v,'string'),false],["received",v=>$scalar(v,'string'),false],["due",v=>$scalar(v,'string'),false],["open",v=>$scalar(v,'boolean'),false],["status",v=>$scalar(v,'string'),false],["tone",v=>$scalar(v,'string'),false]])),false]]),source:"orderBook"},{appEsm:"orderTable",value:["","",false,[],[],[],0.0,0.0,0.0,0.0,false,"","",0.0,"",false,false,false,"",""],pending:false,failed:false,failure:null,active:null,args:()=>[d0(''),$l.s2,$l.s3,$l.s4,$l.s5,true],lastKey:null,seq:0,gate:()=>(!equal(resources[0].value[10],"")),decode:v=>$record(v,[["state",v=>$scalar(v,'string'),false],["text",v=>$scalar(v,'string'),false],["retry",v=>$scalar(v,'boolean'),false],["columns",v=>$array(v).map(v=>$record(v,[["id",v=>$scalar(v,'string'),false],["label",v=>$scalar(v,'string'),false],["note",v=>$scalar(v,'string'),false],["kind",v=>$scalar(v,'string'),false],["width",v=>$scalar(v,'number'),false],["numeric",v=>$scalar(v,'boolean'),false],["sortable",v=>$scalar(v,'boolean'),false],["sort",v=>$scalar(v,'string'),false],["press",v=>$scalar(v,'boolean'),false]])),false],["rows",v=>$array(v).map(v=>$record(v,[["key",v=>$scalar(v,'string'),false],["kind",v=>$scalar(v,'string'),false],["label",v=>$scalar(v,'string'),false],["note",v=>$scalar(v,'string'),false],["tag",v=>$scalar(v,'string'),false],["cells",v=>$array(v).map(v=>$record(v,[["id",v=>$scalar(v,'string'),false],["label",v=>$scalar(v,'string'),false],["kind",v=>$scalar(v,'string'),false],["text",v=>$scalar(v,'string'),false],["full",v=>$scalar(v,'string'),false],["note",v=>$scalar(v,'string'),false],["tone",v=>$scalar(v,'string'),false],["icon",v=>$scalar(v,'string'),false],["ref",v=>$scalar(v,'string'),false],["width",v=>$scalar(v,'number'),false],["numeric",v=>$scalar(v,'boolean'),false],["value",v=>$scalar(v,'string'),false],["editor",v=>$scalar(v,'string'),false],["options",v=>$array(v).map(v=>$record(v,[["value",v=>$scalar(v,'string'),false],["label",v=>$scalar(v,'string'),false]])),false],["mark",v=>$scalar(v,'string'),false],["disabled",v=>$scalar(v,'boolean'),false],["reason",v=>$scalar(v,'string'),false]])),false],["level",v=>$scalar(v,'number'),false],["fold",v=>$scalar(v,'string'),false],["lit",v=>$scalar(v,'boolean'),false],["movable",v=>$scalar(v,'boolean'),false]])),false],["foot",v=>$array(v).map(v=>$record(v,[["key",v=>$scalar(v,'string'),false],["kind",v=>$scalar(v,'string'),false],["label",v=>$scalar(v,'string'),false],["note",v=>$scalar(v,'string'),false],["tag",v=>$scalar(v,'string'),false],["cells",v=>$array(v).map(v=>$record(v,[["id",v=>$scalar(v,'string'),false],["label",v=>$scalar(v,'string'),false],["kind",v=>$scalar(v,'string'),false],["text",v=>$scalar(v,'string'),false],["full",v=>$scalar(v,'string'),false],["note",v=>$scalar(v,'string'),false],["tone",v=>$scalar(v,'string'),false],["icon",v=>$scalar(v,'string'),false],["ref",v=>$scalar(v,'string'),false],["width",v=>$scalar(v,'number'),false],["numeric",v=>$scalar(v,'boolean'),false],["value",v=>$scalar(v,'string'),false],["editor",v=>$scalar(v,'string'),false],["options",v=>$array(v).map(v=>$record(v,[["value",v=>$scalar(v,'string'),false],["label",v=>$scalar(v,'string'),false]])),false],["mark",v=>$scalar(v,'string'),false],["disabled",v=>$scalar(v,'boolean'),false],["reason",v=>$scalar(v,'string'),false]])),false],["level",v=>$scalar(v,'number'),false],["fold",v=>$scalar(v,'string'),false],["lit",v=>$scalar(v,'boolean'),false],["movable",v=>$scalar(v,'boolean'),false]])),false],["total",v=>$scalar(v,'number'),false],["shown",v=>$scalar(v,'number'),false],["start",v=>$scalar(v,'number'),false],["extent",v=>$scalar(v,'number'),false],["hasMore",v=>$scalar(v,'boolean'),false],["sortBy",v=>$scalar(v,'string'),false],["sortDir",v=>$scalar(v,'string'),false],["width",v=>$scalar(v,'number'),false],["fit",v=>$scalar(v,'string'),false],["pin",v=>$scalar(v,'boolean'),false],["tree",v=>$scalar(v,'boolean'),false],["movable",v=>$scalar(v,'boolean'),false],["row",v=>$scalar(v,'string'),false],["column",v=>$scalar(v,'string'),false]]),source:"orderTable"},{platform:{read:(facts=$l.platformFacts)=>[facts?facts[0]:390.0],key:v=>JSON.stringify([v[0]<=499,v[0]<=819,v[0]<=599]),valid:v=>Array.isArray(v)&&v.length===1&&v.every(n=>Number.isInteger(n)&&n>=0)},value:[390.0],enabled:true,pending:false,failed:false,failure:null,active:null,gate:()=>true},{platform:{read:(facts=$l.platformFacts)=>[facts?facts[0]:390.0],key:v=>JSON.stringify([v[0]<820]),valid:v=>Array.isArray(v)&&v.length===1&&v.every(n=>Number.isInteger(n)&&n>=0)},value:[390.0],enabled:true,pending:false,failed:false,failure:null,active:null,gate:()=>true},],mutations=[{get value(){return $l.s44},set value(v){$l.s44=v},mode:"newest",pending:false,failure:null,active:[],waiting:[],then:()=>{if(($l.s44!==null)){if($l.s44[0]){nav=routeMove("open", nav, "/");}else{}}else{write(0,"Orders");}},due:Infinity,next:Infinity,stalled:null,concluded:0,refresh:[],decode:v=>$record(v,[["confirmed",v=>$scalar(v,'boolean'),false]])},];






let bindingVersions=Array(46).fill(0);let routeLocals=new Map(),routeSeen=scopeNew(),acceptedScope=null;






const bindingCache=cacheTrack(new Map()),regionCache=cacheTrack(new Map());


const $modReady=import("/exact-modules.mjs").then(m=>{const pinned=m.pinned;$l.$modHost=m.modules({},{"local/data":()=>pinned("/exact-pkg/local/data/63864db64c5b65f5666477ba4fe46c2216ca35bb001e73d7e5256e9077501a87.mjs",'sha256-Y4ZNtkxbZfVmZHe6T+RsIhbKNbsAHnPX5SVukHdQGoc=')},{},{},{configs:{},grants:""});(0,$l.$modHost)(r);return $l.$modHost;});addEventListener('pagehide',e=>{if(!e.persisted)$l.$modHost?.destroy();});









const focusObserver=new MutationObserver(refreshFocusRecords);
focusObserver.observe(r,{childList:true,subtree:true,attributes:true,attributeFilter:['id']});
refreshFocusTree(r);







const refAttrs=refNames.map(name=>'data-exact-ref-'+name);
const refSelector=refAttrs.map(name=>'['+name+']').join(',');

// Covered visits keep their own fields. Unscoped commands and public IDs
// belong to a single live mount, even if Back still owns hidden copies.




// Public IDs address unique mounts. Keep the row ID for when a second copy appears.




new MutationObserver(mountedReferences).observe(r,{subtree:true,childList:true,attributes:true,attributeFilter:['id','inert','data-route-top',...refAttrs]});
mountedReferences([]);



;
const session=crypto.randomUUID(),generation=1,owner=0,book=new Map();


























const complete=deliver;

addEventListener('pagehide',event=>{if(event.persisted)return;$l.hidden=true;if($l.wake!==null)clearTimeout($l.wake);$l.wake=null;for(const m of mutations){m.waiting=[];m.due=m.next=Infinity;}for(const entry of book.values())if(entry.status==='Pending'){book.delete(entry.capability);entry.controller.abort();}$l.verdict='Accepted';});












const platformRows=resources.map((row,index)=>({row,index})).filter(({row})=>row.platform).map(({index})=>index),platformIndices=new Set(platformRows),platformLatest=new Map(),platformAttempted=new Map();
for(const i of platformRows){const row=resources[i];row.platform.observed=row.value;row.platform.sequence=0;platformLatest.set(i,row.value);platformAttempted.set(i,row.platform.key(row.value));}
const platformCapability=Object.freeze({session,generation,owner,ticket:++$l.ticket,kind:'Subscription'}),platformEntry={platform:true,capability:platformCapability,status:'Subscribed',get sequence(){return resources[platformRows[0]].platform.sequence;}};book.set(platformCapability,platformEntry);






r._viewportReveal?.();addEventListener('resize',platformChanged);


addEventListener('pagehide',platformPageHide);addEventListener('pageshow',platformPageShow);r.addEventListener('exact-retire',platformRetire);























regionScript.remove();adopt(r,view());platformFirst();r._viewportReveal?.();}