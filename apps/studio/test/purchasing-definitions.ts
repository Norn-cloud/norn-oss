export function purchasingViews(from = "purchasing.Order", kind = "int") {
  const view = (name:string, fields:string[]) => ({
    from,viewId:"purchasing."+name,access:"purchasing.review",defaultLimit:1,maxLimit:10,
    ...(name === "outstanding" ? {filter:{
      slice:[{objectType:from,key:"triggerObject",name:"order"}],
      program:{body:{lets:[
        {id:0,op:{kind:"read",path:{alias:"order",property:"received"}}},
        {id:1,op:{kind:"read",path:{alias:"order",property:"amount"}}},
        {id:2,op:{kind:"bin",fun:"lt",lhs:0,rhs:1}},
      ],result:2}},
    }} : {}),
    select:fields.map(name=>({name,ty:{kind},value:name === "orders" || name === "unpaid"
      ? {kind:"aggregate",fun:"count"} : {kind:"aggregate",fun:"sum",path:{property:name === "total" ? "amount" : name}}})),
  })
  return [view("balances",["total","received","orders"]),view("outstanding",["unpaid"])]
}
