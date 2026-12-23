import assert from "node:assert/strict"
import type { BrowserContext, Locator, Page } from "playwright-core"
import type { Journey } from "./sweep-record.ts"
import { currentSpace, pageTarget, spaceTarget } from "./sweep-shell.ts"

const sample = "http://127.0.0.1:8791"

export async function leaveSample(page:Page) {
  if (new URL(page.url()).origin !== sample) return
  const profile = await page.request.get(sample+"/api/me")
  if (profile.status() === 401) return
  const response = await page.request.post(sample+"/api/auth/sign-out",{
    headers:{origin:sample,"x-norn-session":(await profile.json()).sessionPin},
  })
  if (!response.ok()) throw Error("Sample sign-out failed: "+response.status())
}

type Person = "sam" | "kim" | "alex"
type Place = "practice" | "team"

async function enterAs(page: Page, actor: string) {
  const entry = page.getByTestId("sample-" + actor)
  await page.locator('[data-testid^="sample-"]:focus').press(actor.slice(0,1))
  const [response] = await Promise.all([
    page.waitForResponse(r => r.url() === sample+"/api/demo/actors/"+actor && r.request().method() === "POST"),
    entry.and(page.locator(":focus")).press("Enter"),
  ])
  if (!response.ok()) throw Error("Sample sign-in failed: "+response.status())
}

async function choosePerson(page: Page, actor: Person, workspace: Place) {
  await enterAs(page,actor)
  if (actor !== "alex") await page.getByTestId("choose-" + workspace).filter({visible:true}).click({timeout:15000})
}

async function signIn(page: Page, actor: Person, workspace: Place) {
  await page.goto(sample+"/")
  await choosePerson(page,actor,workspace)
}

async function checkEveryPerson(page:Page) {
  const offered = page.locator('[data-testid^="sample-"]').filter({visible:true})
  await leaveSample(page)
  await page.goto(sample+"/")
  await offered.first().waitFor()
  const people = await offered.evaluateAll(entries => entries.map(entry => entry.getAttribute("data-testid")!.slice("sample-".length)))
  for (const actor of people) {
    await page.goto(sample+"/")
    await enterAs(page,actor)
    await page.locator('[data-testid^="choose-"],[data-testid="studio-editor"]').filter({visible:true}).first().waitFor()
    await leaveSample(page)
  }
}

export async function checkPersonSwitch(page:Page) {
  await checkEveryPerson(page)
  const inbox = page.getByTestId("inbox-refresh").filter({visible:true})
  const editor = page.getByTestId("studio-editor")
  const landed = async (path:string,place:Locator,foreign:Locator) => {
    await page.waitForURL(sample+path)
    await place.waitFor()
    assert.equal(await foreign.count(),0)
  }
  const move = async (from:string,ready:Locator,actor:Person,workspace:Place) => {
    await page.goto(sample+from)
    await ready.waitFor()
    await leaveSample(page)
    await page.reload()
    await choosePerson(page,actor,workspace)
  }
  await enterBuilder(page)
  for (const route of ["/studio","/studio/Apps","/studio/company/apps/%2Bobject"]) {
    await move(route,editor,"sam","practice")
    await landed("/",inbox,editor)
    await move("/apps/receivables",page.getByTestId("work-more").filter({visible:true}),"alex","team")
    await landed("/",editor,inbox)
  }
}

export async function checkOpenTabs(context:BrowserContext) {
  const [first,second] = [await context.newPage(),await context.newPage()]
  for (const page of [first,second]) page.setDefaultTimeout(12000)
  const entry = (page:Page) => page.getByTestId("sample-sam").filter({visible:true})
  const queue = (page:Page) => page.getByTestId("work-more").filter({visible:true})
  const open = async () => {
    await enterWork(first)
    for (const page of [first,second]) {
      await page.goto(sample+"/apps/receivables")
      await queue(page).waitFor()
    }
  }
  const cleared = async (page:Page,timeout:number) => {
    await entry(page).waitFor({timeout})
    assert.equal(await queue(page).count(),0)
  }
  await open()
  await first.getByRole("button",{name:/Switch organization$/}).filter({visible:true}).first().click()
  await first.getByTestId("org-change-person").click()
  await cleared(second,3000)
  await cleared(first,3000)
  await open()
  await leaveSample(first)
  await Promise.all([cleared(first,20000),cleared(second,20000)])
}

type AccountAnswer = {roles:"same"|"fewer"|"offline";hold:number}

async function answerAccount(page: Page,answer: AccountAnswer) {
  await page.route("**/api/me",async route => {
    if (answer.roles === "offline") return route.abort()
    const response = await route.fetch()
    if (!response.ok()) return route.fulfill({response})
    const body = await response.json()
    if (answer.hold) await new Promise(done => setTimeout(done,answer.hold))
    await route.fulfill({response,json:answer.roles === "fewer" && Array.isArray(body.roles) ? {...body,roles:[]} : body})
  })
}

export async function checkAccess(context:BrowserContext) {
  const page = await context.newPage(), queue = page.getByTestId("work-more").filter({visible:true}), stopped = page.getByTestId("access-inactive").filter({visible:true})
  const answer: AccountAnswer = {roles:"same",hold:0}
  page.setDefaultTimeout(12000)
  await answerAccount(page,answer)
  await enterWork(page)
  await page.goto(sample+"/apps/receivables")
  await queue.waitFor()
  answer.roles = "offline"
  await page.waitForTimeout(12000)
  assert(await queue.isVisible() && !await stopped.isVisible(),"A lost connection was shown as stopped access")
  answer.roles = "fewer"
  await stopped.waitFor()
  await queue.waitFor({state:"detached"})
  answer.roles = "same"
  await queue.waitFor()
  await page.route("**/api/**",route => new URL(route.request().url()).pathname.endsWith("/api/me") ? route.fallback() : route.fulfill({status:403,json:{status:"inactive"}}))
  answer.roles = "fewer"
  await queue.click()
  await page.getByTestId("work-refresh").filter({visible:true}).click()
  await stopped.waitFor({timeout:4500})
}

export async function checkReturn(context:BrowserContext) {
  const page = await context.newPage(), queue = page.getByTestId("work-more").filter({visible:true}), notice = page.getByTestId("account-checking")
  page.setDefaultTimeout(12000)
  const answer: AccountAnswer = {roles:"same",hold:0}
  await answerAccount(page,answer)
  const turn = (state:"hidden"|"visible") => page.evaluate(state => {
    Object.defineProperty(document,"visibilityState",{configurable:true,get:() => state})
    document.dispatchEvent(new Event("visibilitychange",{bubbles:true}))
  },state)
  const readable = () => page.evaluate(() => [...document.querySelectorAll('[data-testid="work-more"],[data-testid="work-list"],[data-testid="work-scroll"]')].some(item => {
    const box = item.getBoundingClientRect(), top = document.elementFromPoint(box.x+box.width/2,box.y+Math.min(box.height/2,40))
    return top !== null && (item.contains(top) || top.contains(item))
  }))
  const held = () => queue.evaluate(item => document.activeElement === item)
  const away = async (then:AccountAnswer["roles"],wait:number) => {
    await queue.focus()
    assert(await readable(),"The list cannot be reached before the page is left")
    await turn("hidden")
    await page.waitForTimeout(21500)
    assert(!await readable(),"The page stays readable after twenty seconds away")
    answer.roles = then
    answer.hold = wait
    await turn("visible")
  }
  await enterWork(page)
  await page.goto(sample+"/apps/receivables")
  await queue.waitFor()
  await queue.focus()
  answer.hold = 2000
  await page.evaluate(() => {
    const seen = window as unknown as {covers:number;moves:number}, cover = document.getElementById("account-cover")!
    seen.covers = seen.moves = 0
    new MutationObserver(() => { if ((cover as HTMLDialogElement).open) seen.covers++ }).observe(cover,{attributes:true,attributeFilter:["open"]})
    document.addEventListener("focusout",() => { seen.moves++ },true)
  })
  for (let look = 0; look < 20; look++) {
    await turn("hidden")
    await page.waitForTimeout(look % 5 ? 150 : 2500)
    await turn("visible")
    assert(await readable() && await held(),"A short look elsewhere covered the page or lost its focus")
    await page.waitForTimeout(150)
  }
  await page.waitForTimeout(2500)
  const looks = await page.evaluate(() => { const {covers,moves} = window as unknown as {covers:number;moves:number}; return {covers,moves} })
  assert(looks.covers === 0 && looks.moves === 0,"A short look elsewhere showed the cover or moved the focus")
  await away("same",2000)
  assert(!await readable(),"The page came back before the account was checked")
  await notice.waitFor({timeout:1500})
  await notice.waitFor({state:"hidden"})
  assert(await readable() && await held(),"The page came back without its focus")
  await away("same",3000)
  await page.waitForTimeout(500)
  await turn("hidden")
  await page.waitForTimeout(4000)
  await turn("visible")
  await page.waitForTimeout(1500)
  assert(!await readable(),"An answer from before the page was left again brought it back")
  await notice.waitFor({state:"hidden"})
  await away("same",60000)
  await page.getByTestId("account-checking-reload").waitFor({timeout:14000})
  assert(!await readable(),"The page came back without an answer")
  answer.hold = 0
  await page.getByTestId("account-checking-again").click()
  await notice.waitFor({state:"hidden"})
  assert(await readable(),"A new try did not replace the unanswered one")
  await away("offline",0)
  await page.getByTestId("account-checking-again").waitFor()
  await page.keyboard.press("Escape")
  await page.keyboard.press("Escape")
  assert(!await readable(),"The page came back without an answer")
  answer.roles = "same"
  await page.getByTestId("account-checking-again").click()
  await notice.waitFor({state:"hidden"})
  assert(await readable() && await held(),"The page came back without its focus after a new try")
  await away("fewer",1000)
  let seen = false
  for (const end = Date.now()+6000; Date.now() < end && !seen;) seen = await readable()
  assert(!seen,"A person whose role was taken away saw the old page again")
  await page.getByTestId("access-inactive").filter({visible:true}).waitFor()
  answer.roles = "same"
  await queue.waitFor({timeout:20000})
}

export async function enterWork(page: Page,actor:"sam"|"kim" = "sam") {
  await signIn(page,actor,"practice")
  await page.getByTestId("inbox-refresh").or(page.getByTestId("work-more")).filter({visible:true}).first().waitFor()
}

export async function queueTarget(page:Page,id:string):Promise<Locator> {
  const visible = (key:string) => page.getByTestId(key).filter({visible:true})
  const inbox = visible("inbox-refresh")
  if (await inbox.isVisible()) {
    if (id === "@inbox") {
      await (await queueTarget(page,"receivables")).click()
      await visible("work-more").waitFor()
      await page.getByTestId("work-loading").first().waitFor({state:"hidden"})
      return queueTarget(page,id)
    }
    await page.getByTestId("work-loading").first().waitFor({state:"hidden"})
    const queue = visible("inbox-open-"+id)
    if (await queue.isVisible()) return queue
  }
  if (id === "@inbox") return spaceTarget(page,"inbox")
  const phone = page.viewportSize()!.width < 820, space = phone ? "" : await currentSpace(page)
  const target = await pageTarget(page,space,id,{id:"work-"+id,home:id})
  if (await target.isVisible() || space === "inbox") return target
  await (await spaceTarget(page,"inbox")).click()
  await inbox.waitFor()
  return queueTarget(page,id)
}

export async function enterBuilder(page: Page) {
  await signIn(page, "alex", "team")
  await page.getByTestId("studio-editor").waitFor()
  await page.getByTestId("studio-action-create").or(page.getByTestId("studio-app-switch")).first().waitFor()
}

export function assertSampleAccess(gains:string[]) {
  assert.deepEqual(gains.sort(),[
    "Gain · Role Editor · can create Expenses (Editor)",
    "Gain · Role Editor · can edit Expenses (Editor)",
    "Gain · Role Editor · can read expenses (Editor)",
    "Gain · Role Editor · can submit for review Expenses (Editor)",
    "Gain · Role Reviewer · can approve Expenses (Reviewer)",
    "Gain · Role Reviewer · can read expenses (Reviewer)",
  ])
}

async function reviewAccess(page:Page) {
  const wider = page.getByRole("radiogroup",{name:"Wider access",exact:true})
  const heading = page.getByRole("heading",{name:"Access widens",exact:true})
  const picker = page.getByRole("button",{name:/^Wider access/})
  if (!await wider.or(picker).isVisible()) {
    assert(!await heading.isVisible(),"Unconfirmed access gains")
    return
  }
  const lines = await heading.locator("../..").locator("[data-exact-text]").allInnerTexts()
  assert.equal(lines.shift(),"Access widens")
  assertSampleAccess(lines)
  for (const role of ["Editor","Reviewer"]) await page.getByText("Nobody has the "+role+" role in Expenses yet").first().waitFor()
  const confirmed = "I confirm these people gain access"
  if (await picker.isVisible()) {
    assert.equal(await picker.getAttribute("aria-label"),"Wider access: Not confirmed")
    await picker.click()
    await page.getByRole("option",{name:confirmed,exact:true}).click()
    assert.equal(await picker.getAttribute("aria-label"),"Wider access: "+confirmed)
    return
  }
  const radio = (name:string) => wider.getByRole("radio",{name,exact:true})
  assert.equal(await radio("Not confirmed").getAttribute("aria-checked"),"true")
  await radio(confirmed).click()
  assert.equal(await radio(confirmed).getAttribute("aria-checked"),"true")
}

export const journeys: Record<string,Journey> = {
  async work(page,measure) {
    await enterWork(page)
    if (!await page.getByTestId("try-sample").isVisible()) await (await queueTarget(page,"receivables")).click()
    await page.getByTestId("try-sample").click()
    await page.getByTestId("record-import").click()
    await page.getByTestId("work-finish-import").click()
    await page.getByTestId("work-ORD-1045").click()
    await page.getByTestId("offer-request_evidence").click()
    await page.getByTestId("work-check").click()
    await measure(() => page.getByTestId("work-confirm").click(),
      () => page.getByTestId("work-result").filter({ hasText: "Evidence requested" }).waitFor())
    await page.getByTestId("work-notice-details").click()
    const receipt = await page.getByTestId("work-receipt").getAttribute("title")
    if (!receipt || !/^sha256:[a-f0-9]{64}$/.test(receipt)) throw Error("Missing evidence request receipt")
  },
  async builder(page,measure) {
    await enterBuilder(page)
    await page.getByTestId("studio-field-title").fill("Expenses")
    await page.getByTestId("studio-action-create").click()
    await page.getByTestId("studio-notice").filter({ hasText: "Expenses created in your draft." }).waitFor()
    const inspect = page.getByTestId("studio-inspect-mode")
    if (await inspect.isVisible()) await inspect.click()
    await page.getByTestId("studio-field-size").fill("16")
    await page.getByTestId("studio-action-save").click()
    await page.getByTestId("studio-notice").filter({ hasText: "Saved to your draft." }).waitFor()
    await page.getByTestId("studio-review").click()
    await page.getByTestId("studio-action-review").click()
    const publish = page.getByRole("button",{name:"Publish release",exact:true})
    await publish.waitFor()
    await reviewAccess(page)
    await measure(() => publish.click(),
      () => page.getByTestId("studio-notice").filter({ hasText: "Release 1 is live." }).waitFor())
  },
}
