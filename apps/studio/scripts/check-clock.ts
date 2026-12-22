import { readdirSync, readFileSync } from "node:fs"
import { resolve } from "node:path"
import { setCompanyZone, wallInstant, wallText, wallTime } from "../exact/company-time.ts"

const folder = resolve(import.meta.dir, "../exact"), faults: string[] = []
const browserClock = /\.get(?:FullYear|Month|Date|Day|Hours|Minutes|Seconds|TimezoneOffset)\(|\.toLocale(?:Date|Time)?String\(|new Date\([^()]*,/
for (const file of readdirSync(folder).filter(name => name.endsWith(".ts"))) readFileSync(resolve(folder, file), "utf8").split("\n").forEach((line, at) => {
  if (browserClock.test(line)) faults.push(`exact/${file}:${at + 1} reads the browser's clock; use company-time.ts`)
})

const hour = 3600000, start = Date.UTC(2026, 0, 1)
let tried = 0
for (const zone of ["UTC", "Africa/Cairo", "America/New_York", "America/Havana", "Asia/Kolkata", "Australia/Lord_Howe"]) {
  setCompanyZone(zone)
  for (let at = start; at < start + 366 * 24 * hour; at += hour / 2) {
    const text = wallText(at), wall = Date.parse(text + "Z"), back = wallInstant(wall)
    if (wallText(back) !== text) faults.push(`${zone} ${text} does not come back from ${new Date(at).toISOString()}`)
    if (wallTime(new Date(at).toISOString()).slice(0, 19) !== text) faults.push(`${zone} shows two times for ${new Date(at).toISOString()}`)
    const midnight = wallInstant(Date.parse(text.slice(0, 10)))
    if (wallText(midnight).slice(0, 10) !== text.slice(0, 10) || wallText(midnight - 1000).slice(0, 10) >= text.slice(0, 10)) faults.push(`${zone} ${text.slice(0, 10)} starts at the wrong moment`)
    tried++
  }
}

if (faults.length) { console.error(faults.slice(0, 20).join("\n")); process.exit(1) }
console.log(`Company clock: no browser clock in exact/, ${tried} half hours of 2026 hold in 6 zones`)
