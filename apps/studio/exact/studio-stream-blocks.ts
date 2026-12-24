import { reviewSource, reviewSummary, type ReviewInput, type ReviewSpan, type ReviewSummary } from "./review.ts"

type Ballot = {actor:string; option:string}
export type Poll = {
  id:string
  version:number
  question:string
  closed:boolean
  options:readonly {id:string; label:string}[]
  eligible:readonly string[]
  votes:readonly Ballot[]
}

export function projectPoll(poll:Poll, actor:string) {
  const options = new Set(poll.options.map(option => option.id))
  const voters = new Set(poll.votes.map(vote => vote.actor))
  if (!poll.id.trim() || !poll.question.trim() || !Number.isSafeInteger(poll.version) || poll.version < 1 || options.size < 2 || options.size !== poll.options.length ||
    options.has("") || voters.size !== poll.votes.length || poll.votes.some(vote => !options.has(vote.option)))
    throw Error("Invalid poll")
  const mine = poll.votes.find(vote => vote.actor === actor)
  return {
    id:poll.id, version:poll.version, total:poll.votes.length, question:poll.question, closed:poll.closed,
    canVote:!poll.closed && !!actor && poll.eligible.includes(actor) && !mine,
    options:poll.options.map(({id,label}) => ({
      id,label, selected:mine?.option === id, count:poll.votes.filter(vote => vote.option === id).length,
    })),
  }
}

export function vote(poll:Poll, expected:number, actor:string, option:string): Poll {
  if (poll.closed) throw Error("Poll closed")
  if (poll.version !== expected || !Number.isSafeInteger(expected + 1)) throw Error("Poll changed")
  const view = projectPoll(poll, actor)
  if (view.options.some(row => row.selected)) throw Error("Already voted")
  if (!view.canVote || !view.options.some(row => row.id === option)) throw Error("Vote refused")
  return {...poll, version:expected + 1, votes:[...poll.votes,{actor,option}]}
}

export type Decision = { id:string; version:number; actor:string; key:string; verdict:"approve" | "decline" }
export type DecisionReceipt = Decision & {receipt:string}
export type Confirmation = {
  id:string
  version:number
  title:string
  eligible:readonly string[]
  decision?:DecisionReceipt
}

export function decide(block:Confirmation, request:Decision, receipt:string):Confirmation {
  const {id, actor, key, version, verdict} = request
  if (id !== block.id || !key.trim() || !actor || !block.eligible.includes(actor)) throw Error("Decision refused")
  const prior = block.decision
  if (prior) {
    if (prior.key === key && prior.actor === actor && prior.version === version && prior.verdict === verdict) return block
    throw Error("Already decided")
  }
  if (version !== block.version || !Number.isSafeInteger(version + 1) || version < 1 || !receipt.trim() ||
    !["approve","decline"].includes(verdict)) throw Error("Invalid decision")
  return {...block,version:version + 1,decision:{...request,receipt}}
}

export function projectConfirmation(block:Confirmation, actor:string) {
  if (!block.id.trim() || !Number.isSafeInteger(block.version) || block.version < 1 ||
      (block.decision && (block.decision.id !== block.id || block.decision.version + 1 !== block.version ||
        !block.decision.receipt.trim()))) throw Error("Invalid confirmation")
  return {id:block.id, title:block.title, version:block.version, canDecide:!block.decision && !!actor && block.eligible.includes(actor),
    verdict:block.decision?.verdict ?? "", receipt:block.decision?.receipt ?? ""}
}

type TimelineEntry = {
  id:string
  visible:boolean
  day:string
  title:string
  unread?:boolean
  pinned?:boolean
  needsDecision?:boolean
  openPoll?:boolean
}

export function timelineAnchors(entries:readonly TimelineEntry[]) {
  const visible = entries.filter(entry => entry.visible === true)
  if (new Set(visible.map(item => item.id)).size !== visible.length) throw Error("Duplicate timeline entry")
  return visible.flatMap((entry,index) => {
    const prior = visible[index - 1]
    const markers = [
      ...(entry.needsDecision ? ["Needs decision"] : []),
      ...(entry.openPoll ? ["Open poll"] : []),
      ...(entry.pinned ? ["Pinned"] : []),
      ...(entry.unread && !prior?.unread ? ["Unread"] : []),
      ...(entry.day && entry.day !== prior?.day ? [entry.day] : []),
    ]
    if (!markers.length) return []
    return [{id:entry.id, position:index / Math.max(1, visible.length - 1),
      label:markers[0]!, preview:[...markers,entry.title].join(" · ")}]
  })
}

type Anchor = ReturnType<typeof timelineAnchors>[number]
export function scrub(anchors:readonly Anchor[], active:string, input:number | "ArrowUp" | "ArrowDown" | "Home" | "End") {
  if (!anchors.length) return
  if (typeof input === "number") {
    if (!Number.isFinite(input)) return
    return anchors.reduce((best,item) => Math.abs(item.position - input) < Math.abs(best.position - input) ? item : best)
  }
  const index = anchors.findIndex(anchor => anchor.id === active)
  switch (input) {
    case "ArrowUp": return anchors[Math.max(0,index - 1)]
    case "ArrowDown": return anchors[Math.min(anchors.length - 1,index + 1)]
    case "Home": return anchors[0]
    case "End": return anchors.at(-1)
  }
}

export type OcrPage = Pick<ReviewInput,"title" | "originalPath" | "preview" | "segments"> & {
  kind:"pdf" | "image"
  page:number
  fields:readonly (ReviewSpan & {quote:string; rect?:{page:number; x:number; y:number; width:number; height:number}})[]
}

export function evidenceMap(summary:ReviewSummary, source?:OcrPage) {
  if (!source) return reviewSummary(summary)
  if (!Number.isSafeInteger(source.page) || source.page < 1) throw Error("Invalid page")
  const boxes = source.fields.flatMap(({id,quote,rect}) => {
    if (typeof quote !== "string" || !quote) throw Error("Missing quote")
    if (!rect) return []
    const {x,y,width,height,page} = rect
    if (page !== source.page || ![x,y,width,height].every(Number.isFinite) || x < 0 || y < 0 ||
        width <= 0 || height <= 0 || x + width > 1 || y + height > 1) throw Error("Invalid OCR rectangle")
    return [{id,left:x * 100,top:y * 100,width:width * 100,height:height * 100}]
  })
  return reviewSource({...source,boxes})
}
