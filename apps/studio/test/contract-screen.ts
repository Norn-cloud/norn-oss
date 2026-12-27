import assert from "node:assert/strict"
import { cp, mkdir, readdir, symlink } from "node:fs/promises"
import { join, resolve } from "node:path"
import { pathToFileURL } from "node:url"

type Kind = string | readonly ["[" | "?", Kind] | { readonly [key: string]: Kind }
type Value = string | number | boolean | null | readonly Value[] | { readonly [key: string]: Value }
type Element = {
  readonly localName: string; readonly textContent: string; readonly parentNode: Element | null; readonly isConnected: boolean
  getAttribute(name: string): string | null; hasAttribute(name: string): boolean; getElementsByTagName(name: string): Element[]
}
export type Reply = { readonly v: unknown } | { readonly promise: Promise<unknown> } | { readonly stream: (deliver: (reply: { readonly v: unknown }) => void) => Promise<unknown> }

function encode(kind: Kind, value?: Value): unknown {
  if (kind === "s") return value ?? ""
  if (kind === "n") return value ?? 0
  if (kind === "b") return value ?? false
  if (Array.isArray(kind)) return kind[0] === "[" ? (Array.isArray(value) ? value : []).map(item => encode(kind[1], item)) : value ?? null
  const fields = (value ?? {}) as Record<string, Value>, declared = kind as Record<string, Kind>
  for (const name of Object.keys(fields)) assert(name in declared, "Undeclared reply field " + name)
  return Object.entries(declared).map(([name, field]) => encode(field, fields[name]))
}

export async function compileScreen(root: string, contract: string) {
  const checkout = resolve(process.env.EXACT_CHECKOUT ?? assert.fail("Set EXACT_CHECKOUT to the pinned SDK checkout"))
  const source = resolve(import.meta.dir, "../exact"), host = join(checkout, "host"), app = join(root, "app"), site = join(root, "site"), run = join(site, "web-js")
  await mkdir(run, { recursive: true })
  await mkdir(app)
  const names = await readdir(source)
  await Promise.all([
    ...names.filter(name => name.endsWith(".contract") && !name.startsWith("app")).map(name => cp(join(source, name), join(app, name))),
    Bun.write(join(app, "app.contract"), contract),
    Bun.write(join(app, "app.json"), JSON.stringify({ name: "Screen", id: "org.example.screen", app: { id: "org.example.screen", name: "Screen" } })),
    symlink(join(host, "web"), join(site, "web"), "dir"),
  ])
  const staged = Bun.spawnSync(["bash", resolve(import.meta.dir, "../scripts/stage-review.sh"), app, "--studio"], { stdout: "pipe", stderr: "pipe" })
  assert(staged.success, staged.stderr.toString())
  await cp(join(source, "app.forma"), join(app, "app.forma"))
  const { webCompilerFrom } = await import(pathToFileURL(join(host, "web-js/module.mjs")).href)
  const compiler = webCompilerFrom()?.path ?? assert.fail("Install the pinned Exact web tools")
  const built = Bun.spawnSync([compiler, "js", join(app, "app.contract"), "-o", join(root, "out"), "--app", app],
    { env: { ...process.env, EXACT_ROOT: checkout }, stdout: "pipe", stderr: "pipe" })
  assert(built.success, built.stderr.toString() + built.stdout.toString())
  const own = (await readdir(join(host, "web-js"))).filter(name => name.endsWith(".js") && !name.endsWith(".test.js"))
  const shared = (await readdir(join(host, "web"))).filter(name => name.endsWith(".js") && !own.includes(name))
  await Promise.all([
    ...own.filter(name => name !== "paint.js").map(name => cp(join(host, "web-js", name), join(run, name))),
    ...shared.map(name => Bun.write(join(run, name), `export * from "../web/${name}"\n`)),
    ...["app.js", "names.js", "paint.js"].map(name => cp(join(root, "out", name), join(run, name))),
  ])
  return run
}

export async function openScreen(run: string, answer: (source: string, args: readonly unknown[], reply: (value?: Value) => unknown) => Reply) {
  const load = (name: string) => import(pathToFileURL(join(run, name)).href)
  const nothing = () => {}, page = globalThis as unknown as Record<string, unknown>
  const { createDocument } = await load("dom.js")
  const document = createDocument()
  const environment: Record<string, unknown> = {
    document, innerWidth: 1280, innerHeight: 800, devicePixelRatio: 1,
    location: { pathname: "/", search: "", href: "http://screen.invalid/", origin: "http://screen.invalid" },
    history: { replaceState: nothing, pushState: nothing, go: nothing },
    localStorage: { length: 0, key: () => null, getItem: () => null, setItem: nothing, removeItem: nothing },
    addEventListener: nothing, removeEventListener: nothing,
    getComputedStyle: () => ({ fontSize: "16px", getPropertyValue: () => "" }),
    requestAnimationFrame: (frame: () => void) => setTimeout(frame, 0), cancelAnimationFrame: clearTimeout,
    matchMedia: (media: string) => ({ media, matches: false, addEventListener: nothing, removeEventListener: nothing }),
  }
  const before = Object.keys(environment).map(name => [name, Object.getOwnPropertyDescriptor(page, name)] as const)
  for (const [name, value] of Object.entries(environment)) Object.defineProperty(page, name, { value, configurable: true, writable: true })
  const root = document.getElementById("exact-root"), presses = new WeakMap<object, (event: unknown) => void>()
  let base = Object.getPrototypeOf(root)
  while (!Object.hasOwn(base, "addEventListener")) base = Object.getPrototypeOf(base)
  base.addEventListener = function (this: object, type: string, heard: (event: unknown) => void) { if (type === "click") presses.set(this, heard) }
  const style = { setProperty: nothing, removeProperty: nothing, getPropertyValue: () => "" }
  base.scrollIntoView = nothing
  base.focus ??= nothing
  base.sheet = { cssRules: { length: 0, 0: { cssRules: [{ style }] } }, insertRule: () => 0, deleteRule: nothing }
  Object.defineProperty(Object.getPrototypeOf(root), "id", {
    get(this: Element) { return this.getAttribute("id") ?? "" },
    set(this: { setAttribute(name: string, value: string): void }, id: string) { this.setAttribute("id", id) },
  })
  const [{ data, mount, journal }, { sourceTypes }, app] = await Promise.all([load("rt.js"), load("names.js"), load("app.js")])
  data.answer = (source: string, args: readonly unknown[]) => answer(source, args, value => encode(sourceTypes[source][1], value))
  mount(app.default)
  const find = (id: string) => (root.getElementsByTagName("*") as Element[]).find(node => node.getAttribute("data-testid") === id)
  const settle = async () => { for (let turn = 0; turn < 3; turn++) await new Promise(done => setTimeout(done, 0)) }
  await settle()
  return {
    journal: journal as readonly string[],
    find, settle,
    text: () => root.textContent as string,
    async press(id: string) {
      const target = find(id) ?? assert.fail(`No ${id} on screen: ${root.textContent}`)
      assert(!target.hasAttribute("disabled"), id + " is disabled")
      const heard = presses.get(target) ?? assert.fail(id + " takes no press")
      heard({ target, detail: 0, stopPropagation: nothing, preventDefault: nothing })
      await settle()
    },
    close() {
      for (const [name, held] of before) if (held) Object.defineProperty(page, name, held); else delete page[name]
    },
  }
}
