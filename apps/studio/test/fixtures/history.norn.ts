import { Norn, T } from "@norn/authoring/v2"

export const archive = Norn.domain({
  namespace:"archive", version:"1.0.0", scope:["org","environment"], access:"archive.desk", timezone:"UTC",
})
export const Item = Norn.object(archive,{
  name:"Item", implements:["canon.Catalog"], unique:[["id"]],
  properties:{
    id:T.text({maxBytes:64}), code:T.text({maxBytes:64}), label:T.text({maxBytes:64}),
    reading:T.int({lo:0,hi:100}),
  },
})
export const register = Norn.action(archive,{
  id:"register", produces:{item:Item},
  input:{id:Item.properties.id,norn_source_mapping:T.text({maxBytes:4096})},
  decide:ctx=>({write:{item:{id:ctx.input.id,code:ctx.input.id,label:"Instrument",reading:42}}}),
})
export const rename = Norn.action(archive,{
  id:"rename", pins:{item:Item}, input:{label:Item.properties.label},
  decide:ctx=>({write:{item:{label:ctx.input.label}}}),
})
export const revise = Norn.action(archive,{
  id:"revise", pins:{item:Item}, input:{reading:Item.properties.reading},
  decide:ctx=>({write:{item:{reading:ctx.input.reading}}}),
})
export const desk = Norn.access(archive,{id:"desk",roles:["archivist"]})
