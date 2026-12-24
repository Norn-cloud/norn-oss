import { Norn, T } from "@norn/authoring/v2"

export const planning = Norn.domain({
  namespace:"planning",version:"1.0.0",scope:["org","environment"],access:"planning.access",
})

const label = T.text({maxBytes:80})
const count = T.int({lo:0,hi:500})
export const ScheduleEntry = Norn.object(planning,{
  name:"ScheduleEntry",implements:["core.Process"],
  properties:{period:label,station:label,slots:count},
})

export const schedule = Norn.action(planning,{
  id:"schedule",produces:{shift:ScheduleEntry},input:{period:label,station:label,slots:count},
  decide:ctx=>({write:{shift:{period:ctx.input.period,station:ctx.input.station,slots:ctx.input.slots}}}),
})

export const coverage = Norn.view(planning,{
  id:"coverage",from:ScheduleEntry,groupBy:["period","station","slots"],
  select:{period:row=>row.period,station:row=>row.station,slots:row=>row.slots},
  orderBy:[{column:"period",direction:"asc"}],limit:{default:12,max:24},
})

export const access = Norn.access(planning,{id:"access",roles:["planner"]})
