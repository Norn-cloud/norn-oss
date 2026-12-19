export async function checkInbox() {
  if (location.hostname !== "127.0.0.1" || document.title !== "Norn Inbox") throw Error("Open the local inbox")
  const find = (id: string) => document.querySelector<HTMLElement>('[data-testid="' + id + '"]')
  const get = (id: string) => {
    const element = find(id)
    if (!element || !element.getClientRects().length) throw Error("Missing " + id)
    return element
  }
  const frame = () => new Promise<number>((resolve) => requestAnimationFrame(resolve))
  async function until(label: string, condition: () => boolean) {
    const end = performance.now() + 5000
    while (!condition()) {
      if (performance.now() >= end) throw Error("Timed out waiting for " + label)
      await frame()
    }
  }
  async function ready(id: string) {
    await until(id, () => Boolean(find(id)?.getClientRects().length))
    await frame()
    await frame()
    return get(id)
  }
  const click = async (id: string) => (await ready(id)).click()
  function input(id: string, value: string) {
    const element = get(id) as HTMLInputElement | HTMLTextAreaElement
    element.value = value
    element.dispatchEvent(new Event("input", { bubbles: true }))
  }
  const checked: string[] = []
  async function checkPDF(label: string) {
    await ready("wire-name")
    const panel = document.getElementById("mapping-panel")!.getBoundingClientRect()
    const projection = document.getElementById("mapping-projection")!.getBoundingClientRect()
    for (const field of ["name", "site", "amount", "fee", "reference"]) {
      const box = get("box-" + field).getBoundingClientRect()
      const target = document.getElementById("mapping-target-" + field)?.getBoundingClientRect()
      const path = get("wire-" + field).querySelector("path")
      const matrix = path?.getScreenCTM()
      if (!target || !matrix || !path) throw Error(label + " missing endpoint " + field)
      const start = path.getPointAtLength(0).matrixTransform(matrix)
      const end = path.getPointAtLength(path.getTotalLength()).matrixTransform(matrix)
      const offset = Math.max(
        Math.min(Math.abs(start.x - panel.right), Math.abs(start.x - panel.left)),
        Math.min(Math.abs(end.x - projection.left), Math.abs(end.x - projection.right)),
        Math.abs(start.y - box.top - box.height / 2),
        Math.abs(end.x - target.left - target.width / 2),
        Math.abs(end.y - target.top - target.height / 2),
      )
      if (!Number.isFinite(offset) || offset > 1) throw Error(label + " misaligned " + field)
    }
    checked.push(label)
  }
  const singleColumn = () => {
    if (find("find") || find("toggle-list") || document.getElementById("mapping-panel"))
      throw Error("The composer opened a source inspector")
  }
  const draft = "I want to take time off next weekend"
  const message = () => (get("composer") as HTMLTextAreaElement).value
  const canSend = () => !(get("confirm") as HTMLButtonElement).disabled
  await ready("composer")
  singleColumn()
  const checkControls = () => {
    for (const id of ["intent-composer", "confirm", "pin-mine-requests", "page-mine-write"]) {
      if (getComputedStyle(get(id)).boxShadow !== "none") throw Error("Raised control " + id)
    }
    for (const id of ["confirm", "preferences-mine", "page-mine-write"]) {
      const icon = get(id).querySelector("img[data-symbol-path]")
      if (!icon) throw Error("Missing utility icon " + id)
      const { width, height } = icon.getBoundingClientRect()
      if (width !== height || !Number.isInteger(width) || width < 12 || width > 16)
        throw Error("Unexpected utility icon size " + id)
      const area = get(id).getBoundingClientRect()
      if (area.width < 24 || area.height < 24) throw Error("Small target " + id)
    }
  }
  checkControls()
  const match = (text: string) => Array.from(document.querySelectorAll<HTMLButtonElement>('[data-testid^="match-"]'))
    .find((el) => el.getAttribute("aria-label")?.startsWith(text + ","))
  await click("browse-objects")
  await until("admitted types", () => Boolean(match("Request")))
  match("Request")!.click()
  await ready("filter-type")
  await click("back-matches")
  input("composer", "PTO")
  input("composer", "tim")
  await until("object search", () => Boolean(match("Time off")))
  match("Time off")!.click()
  await ready("date-picker")
  if (message().toLowerCase() !== "time off" || canSend()) throw Error("A search result filled in a date")
  await click("day-2026-12-22")
  await click("day-2026-12-24")
  await click("apply-dates")
  const range = await ready("revise-choice")
  if (!range.innerText.includes("22 Dec") || !range.innerText.includes("24 Dec") || !canSend())
    throw Error("Calendar selection is not editable")
  await click("revise-choice")
  await ready("composer")
  if (!message().endsWith("2026-12-22 to 2026-12-24") || canSend()) throw Error("Editing lost the range")
  input("composer", draft)
  await ready("choice-2026-12-25")
  const { decorations, decorationStyles } = get("composer").dataset
  const marks = JSON.parse(decorations ?? "{}")
  const styles = JSON.parse(decorationStyles ?? "{}")
  if (marks.value !== draft || marks.spans?.length !== 2) throw Error("Missing draft highlights")
  for (const [name, phrase] of [["requestPhrase", "time off"], ["choicePhrase", "next weekend"]] as const) {
    const span = marks.spans.find((run: { name: string }) => run.name === name)
    if (!span || draft.slice(span.start, span.end) !== phrase || !styles[name]?.includes("background-color:"))
      throw Error("Incorrect highlight for " + phrase)
  }
  await click("choice-2026-12-25")
  const selection = await ready("revise-choice")
  checkControls()
  if (selection.querySelector('[data-testid^="request-phrase-"]')?.textContent !== "time off")
    throw Error("Date selection lost the request highlight")
  if (!selection.innerText.includes("25 Dec") || !canSend() || find("intent-options") || find("result"))
    throw Error("Expected an editable date and an explicit send button")
  await click("revise-choice")
  await ready("composer")
  if (message() !== draft || canSend()) throw Error("Edit must restore the words and clear the choice")
  input("composer", "I can’t sign in")
  await ready("choice-routine")
  if (canSend() || find("choice-2026-12-25")) throw Error("The previous date leaked into support")
  input("composer", draft)
  await ready("choice-2026-12-25")
  singleColumn()
  checked.push("flat controls, utility icons, phrase highlights, object search, calendar, date, correction and priority")
  await click("space-mine-ops")
  const mail = await ready("chunk-amount")
  if (mail.innerText !== "5k" || !get("field-amount").innerText.includes("5,000"))
    throw Error("Source and presented amounts must remain distinct")
  await click("chunk-amount")
  await frame()
  const path = get("wire-amount").querySelector("path")
  const src = document.getElementById("mapping-panel")?.getBoundingClientRect()
  const matrix = path?.getScreenCTM()
  if (!path || !src || !matrix) throw Error("Missing message connector")
  const start = path.getPointAtLength(0).matrixTransform(matrix)
  if (Math.min(Math.abs(start.x - src.left), Math.abs(start.x - src.right)) > 1 || find("wire-name"))
    throw Error("Message connector missed the source")
  await click("field-amount")
  if (!get("located").innerText.includes("3/3")) throw Error("Missing field count")
  if (!find("item-transfer")) await click("toggle-list")
  await click("item-transfer")
  await ready("missing-site")
  if (!get("located").innerText.includes("2/3") || find("wire-site") || canSend() || find("suggestion"))
    throw Error("Missing site must require a choice")
  await click("choice-west")
  if (!canSend() || find("result")) throw Error("Selection should not send")
  checked.push("original amount, source edge, missing site and required choice")
  if (!find("item-pdf")) await click("toggle-list")
  await click("item-pdf")
  await ready("document")
  if (get("marks").getAttribute("aria-pressed") !== "true") await click("marks")
  await checkPDF("open")
  if (!find("suggestion") || find("choice-east") || !canSend() || find("result"))
    throw Error("A single suggestion requires one explicit proposal")
  if (!find("item-pdf")) await click("toggle-list")
  await click("item-pdf")
  await checkPDF("reselect")
  if (find("find")) {
    input("find", "pdf")
    await checkPDF("filter")
    input("find", "")
    await click("item-pdf")
  }
  await click("box-amount")
  await frame()
  if (find("wire-site") || !find("wire-amount")) throw Error("Focus failed")
  await click("field-amount")
  await checkPDF("focus and restore")
  await click("marks")
  await frame()
  if (find("wire-amount") || find("box-name")) throw Error("Highlights remain visible")
  await click("marks")
  await checkPDF("hide and show")
  await click("space-ops-mine")
  await ready("choice-2026-12-25")
  singleColumn()
  if (message() !== draft || canSend() || find("item-pdf") || find("choice-east")) throw Error("Mixed workspaces")
  await click("space-mine-ops")
  await checkPDF("return to Operations")
  await click("pin-ops-mapper")
  await ready("composer")
  singleColumn()
  if (message() !== "" || canSend()) throw Error("A personal draft leaked into Operations")
  const payment = "Sent Ahmed 5k"
  input("composer", payment)
  await until("find match", canSend)
  await click("space-ops-mine")
  await ready("choice-2026-12-25")
  if (message() !== draft || canSend()) throw Error("Personal draft changed")
  await click("space-mine-ops")
  await ready("composer")
  if (message() !== payment || !canSend()) throw Error("Payment draft changed")
  singleColumn()
  checked.push("distinct drafts across spaces")
  return { width: innerWidth, height: innerHeight, checked }
}

if (import.meta.main) console.log("(" + checkInbox.toString() + ")()")
