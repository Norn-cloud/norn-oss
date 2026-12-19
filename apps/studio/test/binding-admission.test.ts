import { expect, test } from "bun:test"
import { join } from "node:path"
import { assertHostBinding } from "../exact/bindings.ts"
import { admitBindings, hostBindings } from "../scripts/binding-admission.ts"

const dir = join(import.meta.dir,"../exact")

test("all Exact host bindings receive native Norn admission and round trip", () => {
  const result = admitBindings(dir)
  expect(result.projection).toEqual(hostBindings)
  expect(result.projection.length).toBe(32)
  expect(result.projection.map(binding => binding.id)).toHaveLength(new Set(result.projection.map(binding => binding.id)).size)
  expect(new Set(result.projection.flatMap(binding => binding.surfaces))).toEqual(new Set(["preview","web","native"]))
})

test("preview-only operations remain callable only in the local preview surface", () => {
  const { projection } = admitBindings(dir)
  expect(assertHostBinding(projection,"compose",["Board",true,false],true,"web").id).toBe("compose")
  expect(assertHostBinding(projection,"setOrderFlag",["ORD-1",1,true],true,"web").effect).toBe("action")
  expect(assertHostBinding(projection,"automationCatalog",["pin",""],true,"native").id).toBe("automationCatalog")
  expect(() => assertHostBinding(projection,"compose",["Board",true,false],false,"web")).toThrow("Norn denied")
  expect(() => assertHostBinding(projection,"setOrderFlag",["ORD-1",1,true],false,"web")).toThrow("Norn denied")
})

test("web-only server operations and typed argument positions fail closed", () => {
  const { projection } = admitBindings(dir)
  expect(assertHostBinding(projection,"connectorChange",["connect","id","name","account","scope"],false,"web").effect).toBe("action")
  const selection = ["", "", "member"]
  expect(assertHostBinding(projection,"installedViews",selection,false,"web").effect).toBe("read")
  for (const [preview, host] of [[true,"web"], [false,"native"]] as const)
    expect(() => assertHostBinding(projection,"installedViews",selection,preview,host)).toThrow("Norn denied")
  for (const args of [["",""], ["","",false], ["","","member","other"]])
    expect(() => assertHostBinding(projection,"installedViews",args,false,"web")).toThrow("Norn denied")
  expect(assertHostBinding(projection,"fieldLineage",["Order","1","pin","amount"],false,"web").arity).toBe(4)
  expect(() => assertHostBinding(projection,"connectorChange",["connect","id","name","account","scope"],true,"web")).toThrow("Norn denied")
  expect(() => assertHostBinding(projection,"fieldLineage",["Order","1","pin","amount"],false,"native")).toThrow("Norn denied")
  expect(() => assertHostBinding(projection,"compose",["Board","true",false],true,"web")).toThrow("Norn denied")
  expect(() => assertHostBinding(projection,"unknown",[],false,"web")).toThrow("Norn denied")
})

test("mode-specific overloads and fixed host calls preserve declared arities", () => {
  const { projection } = admitBindings(dir)
  expect(assertHostBinding(projection,"automationCatalog",["pin","cursor"],false,"web").id).toBe("automationCatalog")
  expect(assertHostBinding(projection,"objects",["Order","pin"],false,"web").id).toBe("objects.2")
  expect(assertHostBinding(projection,"objects",["Order","pin","after","focus"],true,"web").id).toBe("objects.4")
  expect(assertHostBinding(projection,"orderBook",[],false,"native").arity).toBe(0)
  expect(assertHostBinding(projection,"profile",[],true,"web").arity).toBe(0)
  expect(() => assertHostBinding(projection,"automationCatalog",["pin"],true,"web")).toThrow("Norn denied")
  expect(() => assertHostBinding(projection,"objects",["Order","pin","after"],false,"native")).toThrow("Norn denied")
})
