import { choice, fieldValue, type Form, type Values } from "./studio-form.ts"
import type { PostCell } from "./studio-fork.ts"

const meaning = {
  empty:"No personal text is kept for this record.",
  kept:"The text is kept. People who may see it can read it.",
  suspended:"The text is hidden. Its key is still kept, so this can be stopped.",
  destroying:"The key is being deleted. This can no longer be stopped.",
  destroyed:"The key is deleted. The key service's own backups may still hold it.",
  erased:"The text is erased. Nobody can read it again.",
} satisfies Record<string,string>

const day = (value:unknown) => typeof value==="number" && Number.isSafeInteger(value) ? new Date(value).toISOString().slice(0,10) : undefined

export function standing(told:Record<string,unknown>) {
  const {state,stuck}=told
  if (typeof state!=="string" || !Object.hasOwn(meaning,state)) throw Error("The cell returned an incomplete answer.")
  const until=day(told.destroysAtMs), held=day(told.recoverableUntilMs)
  return [meaning[state as keyof typeof meaning],
    ...(until ? ["Its key is deleted on "+until+"."] : []),
    ...(held ? ["Backups may hold the key until "+held+"."] : []),
    ...(typeof told.askedBy==="string" ? ["Asked for by "+told.askedBy+"."] : []),
    ...(typeof stuck==="string" ? ["Deletion is stuck: "+stuck+". Erase again to retry."] : [])]
}

export function personalText(f:Form,types:readonly string[],post:PostCell) {
  f.heading("Personal text","Erasing hides a person's text at once and deletes its key after a wait. The rest of the record stays.")
  f.select("type","Record type",types.map(type=>choice(type)))
  f.field("record","Record id","")
  f.select("wait","Delete the key after",[choice("7","7 days"),choice("14","14 days")],"14")
  const about=(values:Values)=>{
    const record=fieldValue(values,"record")
    if (!record) throw Error("Enter the record's id.")
    return {objectType:fieldValue(values,"type"),record}
  }
  const shown=(lines:string[])=>({readOnly:true,message:"",lines})
  f.action("personal-state","See where it stands",async values=>shown(standing(await post("personal:state",about(values)))))
  f.action("personal-keep","Stop the erasure",async values=>shown(standing(await post("personal:keep",about(values)))),"quiet")
  f.action("personal-recheck","Look for erased keys again",async ()=>{
    await post("personal:recheck",{})
    return shown(["Every finished erasure is being checked again. Do this after storage or the key service was restored."])
  },"quiet")
  f.action("personal-erase","Erase this person's text",async values=>
    shown(standing(await post("personal:erase",{...about(values),waitDays:Number(fieldValue(values,"wait"))}))),"danger")
}
