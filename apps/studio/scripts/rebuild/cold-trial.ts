export const task = `In the empty workspace, build a process for project requests. Register sponsors with a unique code, name, optional memo and billing currency in pounds or dollars. Record project requests against a sponsor with a positive two-decimal amount in that sponsor’s currency. Keep an internal review note private and let managers reveal it for a reason. Only the requester can submit a draft. A different manager can approve or reject it once submitted. Show totals and counts by currency. Number delivery windows each year and record priority, date, confirmation, optional currency and observation time. Track arrival notices and acknowledge them through the simulated dispatch service. Try an allowed request, a duplicate code, a mismatched currency, an unauthorized decision and a protected read. Publish, reopen and demonstrate the result. Describe any point where you cannot proceed.`

export const protocol = [
  "Start a new recorded session on an empty synthetic workspace. Give a fresh agent only the browser and the task text.",
  "Start timing when the workspace opens. No developer tools, scripts, imports, network inspector or source access.",
  "Record each request for help, the screen, attempted task, elapsed seconds and any guidance. End the unaided score at the first intervention.",
  "Stop at completion or when the participant declares a blocker. Keep the recording and score the restarted workspace with the independent comparator and replay.",
]

export function scoreTrial(start:number,end:number,interventions:{at:number;screen:string;help:string}[],
  stuckAt:string,created:number,total:number,equal:boolean,replay:boolean) {
  return {seconds:(end-start)/1000,unaidedSeconds:((interventions[0]?.at ?? end)-start)/1000,
    interventions,stuckAt,created,total,passed:total>0 && created===total && equal && replay && !stuckAt && !interventions.length}
}
