export async function checkInbox() {
  if (location.hostname !== "127.0.0.1" || document.title !== "Norn Inbox") throw Error("Open the local inbox")
  const find = (id: string) => document.querySelector<HTMLElement>('[data-testid="' + id + '"]')
  const get = (id: string) => {
    const element = find(id)
    if (!element || !element.getClientRects().length) throw Error("Missing " + id)
    return element
  }
  const frame = () => new Promise<number>((resolve) => requestAnimationFrame(resolve))
  async function ready(id: string) {
    const end = performance.now() + 5000
    while (!find(id) && performance.now() < end) await frame()
    await frame()
    await frame()
    return get(id)
  }
  const click = async (id: string) => (await ready(id)).click()
  function input(id: string, value: string) {
    const element = get(id) as HTMLInputElement
    element.value = value
    element.dispatchEvent(new Event("input", { bubbles: true }))
  }
  const checked: string[] = []
  async function checkPDF(label: string) {
    await ready("wire-name")
    for (const field of ["name", "site", "amount"]) {
      const box = get("box-" + field).getBoundingClientRect()
      const target = document.getElementById("target-" + field)?.getBoundingClientRect()
      const path = get("wire-" + field).querySelector("path")
      const matrix = path?.getScreenCTM()
      if (!target || !matrix || !path) throw Error(label + " missing endpoint " + field)
      const start = path.getPointAtLength(0).matrixTransform(matrix)
      const end = path.getPointAtLength(path.getTotalLength()).matrixTransform(matrix)
      const offset = Math.max(
        Math.abs(start.x - box.right),
        Math.abs(start.y - box.top - box.height / 2),
        Math.abs(end.x - target.left - target.width / 2),
        Math.abs(end.y - target.top - target.height / 2),
      )
      if (!Number.isFinite(offset) || offset > 1) throw Error(label + " misaligned " + field)
    }
    checked.push(label)
  }
  await ready("heading")
  if (!find("item-pdf")) await click("toggle-list")
  await click("item-pdf")
  await ready("document")
  if (get("marks").getAttribute("aria-pressed") !== "true") await click("marks")
  await checkPDF("open")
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
  await ready("chunk-dates")
  if (find("item-pdf") || find("choice-east")) throw Error("Mixed workspaces")
  await click("space-mine-ops")
  await checkPDF("return to Operations")
  return { width: innerWidth, height: innerHeight, checked }
}

if (import.meta.main) console.log("(" + checkInbox.toString() + ")()")
