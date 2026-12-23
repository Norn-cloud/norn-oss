import { expect, test } from "bun:test"
import { join } from "node:path"
import { admitDefinition } from "../scripts/screen-admission.ts"
import { assertHostBinding } from "../exact/bindings.ts"
import { admitBindings, hostOperations } from "../scripts/binding-admission.ts"

const dir = join(import.meta.dir,"../exact")

test("all Exact host bindings receive native Norn admission and round trip", () => {
  const result = admitBindings(dir)
  expect(result.projection).toEqual(hostOperations)
  expect(result.projection.length).toBe(64)
  expect(result.projection.some(binding => binding.name === "signIn")).toBe(false)
  expect(result.projection.map(binding => binding.id)).toHaveLength(new Set(result.projection.map(binding => binding.id)).size)
  expect(new Set(result.projection.flatMap(binding => binding.surfaces))).toEqual(new Set(["preview","web","native"]))
})

test("native admission denies publishing local dashboard write bindings to the web", () => {
  for (const name of ["previewPage","compose","keepPage"]) {
    const operations = hostOperations.map(op => op.name === name ? {...op,surfaces:["preview","web"]} : op)
    expect(() => admitDefinition(dir,"bindings","studio","configure_bindings","BindingCatalog",{operations}))
      .toThrow("Native admission refused")
  }
},15000)

test("native view admission refuses unsigned reads or a save described as a read", () => {
  for (const name of ["reportEvidence","saveReport"]) {
    const operations = hostOperations.map(op => op.name !== name ? op : name === "saveReport"
      ? {...op,effect:"read"} : {...op,surfaces:["preview"]})
    expect(() => admitDefinition(dir,"bindings","studio","configure_bindings","BindingCatalog",{operations}))
      .toThrow("Native admission refused")
  }
},15000)

test("the planning screens refuse a write named as a read, a read named as a write and any other surface", () => {
  const planning = { loadPlan: "read", previewPlan: "read", checkPlan: "read", applyPlan: "action", previewBudget: "read", actBudget: "action" }
  for (const [name, effect] of Object.entries(planning)) {
    expect(hostOperations.find(op => op.name === name)?.effect).toBe(effect as "read")
    for (const change of [{ effect: effect === "read" ? "action" : "read" }, { surfaces: ["preview", "web"] }]) {
      const operations = hostOperations.map(op => op.name === name ? { ...op, ...change } : op)
      expect(() => admitDefinition(dir,"bindings","studio","configure_bindings","BindingCatalog",{operations}))
        .toThrow("planning_screens")
    }
  }
},30000)

test("preview-only operations remain callable only in the local preview surface", () => {
  const { projection } = admitBindings(dir)
  expect(assertHostBinding(projection,"previewPage",["page",0],true,"web").id).toBe("previewPage")
  expect(() => assertHostBinding(projection,"previewPage",["page",0],false,"web")).toThrow("Norn denied")
  expect(assertHostBinding(projection,"compose",["Board",true,false],true,"web").id).toBe("compose")
  expect(assertHostBinding(projection,"setOrderFlag",["ORD-1",1,true],true,"web").effect).toBe("action")
  expect(assertHostBinding(projection,"automationCatalog",["pin","","ar"],true,"native").id).toBe("automationCatalog")
  expect(() => assertHostBinding(projection,"compose",["Board",true,false],false,"web")).toThrow("Norn denied")
  expect(() => assertHostBinding(projection,"setOrderFlag",["ORD-1",1,true],false,"web")).toThrow("Norn denied")
})

test("web-only server operations and typed argument positions fail closed", () => {
  const { projection } = admitBindings(dir)
  expect(assertHostBinding(projection,"cards",["query","pin"],false,"web").effect).toBe("read")
  for (const [name,args] of [["connectorCatalog",["pin","ar"]],["connectorRequirements",["pin","mail","ar"]],
    ["connectorChange",["pin","link","","",""]],["objectTimeline",["Item","one","pin",1,"ar"]],
    ["evidence",["Item","one","pin","Lineage",1,"ar"]],["fieldLineage",["Item","one","pin","label",1,"ar"]]] as const) {
    expect(assertHostBinding(projection,name,args,false,"web").name).toBe(name)
    expect(()=>assertHostBinding(projection,name,args,false,"native")).toThrow("Norn denied")
    expect(()=>assertHostBinding(projection,name,args.slice(0,-1),false,"web")).toThrow("Norn denied")
  }
  expect(() => assertHostBinding(projection,"cards",["query"],false,"web")).toThrow("Norn denied")
  expect(() => assertHostBinding(projection,"cards",["query","pin"],false,"native")).toThrow("Norn denied")
  expect(assertHostBinding(projection,"studioLayout",[{},[],"active","ar"],false,"web").effect).toBe("local")
  expect(assertHostBinding(projection,"studioIntent",["rules","en","Test",[],[],[]],false,"web").effect).toBe("local")
  expect(() => assertHostBinding(projection,"studioIntent",["rules","en","Test",[],[]],false,"web")).toThrow("Norn denied")
  expect(assertHostBinding(projection,"studioAppFile",["app:/tmp/picked/design.json"],false,"web").effect).toBe("read")
  expect(() => assertHostBinding(projection,"studioAppFile",["app:/tmp/picked/design.json"],true,"web")).toThrow("Norn denied")
  expect(() => assertHostBinding(projection,"studioAppFile",["app:/tmp/picked/design.json"],false,"native")).toThrow("Norn denied")
  const review = ["page","pin",{path:"",contents:"",kind:"records"}]
  expect(assertHostBinding(projection,"inspectImport",[...review,"ar"],false,"web").effect).toBe("read")
  expect(assertHostBinding(projection,"recordImport",[...review,"proof","ar"],false,"web").effect).toBe("action")
  expect(() => assertHostBinding(projection,"recordImport",[...review,"proof","ar"],true,"web")).toThrow("Norn denied")
  expect(() => assertHostBinding(projection,"recordImport",[...review,"proof","ar"],false,"native")).toThrow("Norn denied")
  expect(assertHostBinding(projection,"studioView",["pin","app","model","name","en"],false,"web").effect).toBe("read")
  const edit = ["pin","app","model","name","stamp",{ command:"save", values:[] }]
  expect(assertHostBinding(projection,"studioEdit",edit,false,"web").effect).toBe("action")
  expect(() => assertHostBinding(projection,"studioEdit",edit,false,"native")).toThrow("Norn denied")
  expect(() => assertHostBinding(projection,"studioEdit",edit,true,"web")).toThrow("Norn denied")
  expect(assertHostBinding(projection,"trySample",["sam",false],false,"web").effect).toBe("action")
  expect(() => assertHostBinding(projection,"trySample",["sam",false],false,"native")).toThrow("Norn denied")
  expect(assertHostBinding(projection,"connectorChange",["connect","id","name","account","scope"],false,"web").effect).toBe("action")
  expect(assertHostBinding(projection,"studioAccess",["scope","Ontology","ar"],false,"web").effect).toBe("read")
  expect(() => assertHostBinding(projection,"studioAccess",["scope","Ontology","ar"],true,"web")).toThrow("Norn denied")
  expect(assertHostBinding(projection,"reportEvidence",["scope","identity","record"],false,"web").effect).toBe("read")
  const answers = ["scope","identity","record","confirmed",""]
  const check = [...answers,"ar"]
  const submit = [...answers,"proof","ar"]
  expect(assertHostBinding(projection,"checkReport",check,false,"web").effect).toBe("read")
  expect(assertHostBinding(projection,"saveReport",submit,false,"web").effect).toBe("action")
  expect(() => assertHostBinding(projection,"saveReport",check,false,"web")).toThrow("Norn denied")
  for (const [preview, host] of [[true,"web"], [false,"native"]] as const) {
    expect(() => assertHostBinding(projection,"checkReport",check,preview,host)).toThrow("Norn denied")
    expect(() => assertHostBinding(projection,"saveReport",submit,preview,host)).toThrow("Norn denied")
  }
  const selection = ["", "", "member", "ar"]
  expect(assertHostBinding(projection,"installedViews",selection,false,"web").effect).toBe("read")
  expect(assertHostBinding(projection,"reviewLookup",[[],""],false,"web").effect).toBe("local")
  expect(() => assertHostBinding(projection,"reviewLookup",[[],""],false,"native")).toThrow("Norn denied")
  expect(() => assertHostBinding(projection,"reviewLookup",[[],false],false,"web")).toThrow("Norn denied")
  for (const [preview, host] of [[true,"web"], [false,"native"]] as const)
    expect(() => assertHostBinding(projection,"installedViews",selection,preview,host)).toThrow("Norn denied")
  for (const args of [["","","ar"], ["","",false,"ar"], ["","","member","other","ar"]])
    expect(() => assertHostBinding(projection,"installedViews",args,false,"web")).toThrow("Norn denied")
  expect(() => assertHostBinding(projection,"connectorChange",["connect","id","name","account","scope"],true,"web")).toThrow("Norn denied")
  expect(() => assertHostBinding(projection,"compose",["Board","true",false],true,"web")).toThrow("Norn denied")
  expect(() => assertHostBinding(projection,"unknown",[],false,"web")).toThrow("Norn denied")
})

test("mode-specific overloads and fixed host calls preserve declared arities", () => {
  const { projection } = admitBindings(dir)
  expect(assertHostBinding(projection,"automationCatalog",["pin","cursor","ar"],false,"web").id).toBe("automationCatalog")
  expect(assertHostBinding(projection,"objects",["Order","pin","after","focus","ar"],false,"web").id).toBe("objects")
  expect(assertHostBinding(projection,"objects",["Order","pin","after","focus","ar"],true,"web").id).toBe("objects")
  expect(assertHostBinding(projection,"orderBook",["",false,"ar"],false,"native").arity).toBe(3)
  expect(assertHostBinding(projection,"orderBook",["pin",true,"en"],false,"web").effect).toBe("read")
  for (const invalid of [["pin"],["pin",true],["pin","true","en"]])
    expect(() => assertHostBinding(projection,"orderBook",invalid,false,"web")).toThrow("Norn denied")
  expect(() => assertHostBinding(projection,"orderBook",[],false,"web")).toThrow("Norn denied")
  expect(assertHostBinding(projection,"profile",["","ar"],false,"web").arity).toBe(2)
  expect(() => assertHostBinding(projection,"profile",[],true,"web")).toThrow("Norn denied")
  expect(() => assertHostBinding(projection,"automationCatalog",["pin"],true,"web")).toThrow("Norn denied")
  for (const short of [["Order","pin","ar"],["Order","pin","after","ar"]])
    expect(() => assertHostBinding(projection,"objects",short,false,"web")).toThrow("Norn denied")
})
