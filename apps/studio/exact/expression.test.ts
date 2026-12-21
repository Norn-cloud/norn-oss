import { describe, expect, test } from "bun:test"
import { expressionSource, formatExpression, parseExpression, type ExpressionScope } from "./expression.ts"

const scope:ExpressionScope = {
  rows:{type:{kind:"list",maxLen:10,inner:{kind:"record",members:[{name:"amount",type:{kind:"int",lo:0,hi:8}}]}},source:"ctx.rows"},
  amount:{type:{kind:"decimal",scale:3,lo:"0",hi:"1000",rounding:"half_even"},source:"ctx.amount"},
  maybe:{type:{kind:"option",inner:{kind:"int",lo:0,hi:8}},source:"ctx.maybe"},
  flag:{type:{kind:"bool"},source:"ctx.flag"},
}
describe("typed draft expressions",()=>{
  test("lowers decimal arithmetic with explicit precision",()=>{
    expect(expressionSource(parseExpression("round(div(amount, 3, 4, half_even), 4, half_even)",scope),scope)).toBe('E.round(E.div(ctx.amount,E.int(3),{scale:4,rounding:"half_even"}),4,"half_even")')
  })
  test("lowers option handling, folds and pattern matches",()=>{
    expect(expressionSource(parseExpression("orElse(maybe, 0)",scope),scope)).toBe("E.orElse(ctx.maybe,E.int(0))")
    expect(expressionSource(parseExpression("fold(rows, 0, (acc,item) => acc + item.amount)",scope),scope)).toBe("E.fold(ctx.rows,E.int(0),(acc,item)=>E.add(acc,item.amount))")
    expect(expressionSource(parseExpression("match(maybe, none => 0, any => 1)",scope),scope)).toBe("Norn.match([ctx.maybe],[{when:[P.none()],value:E.int(0)},{when:[P.any()],value:E.int(1)}])")
  })
  test("formats boolean conditions",()=>expect(formatExpression(parseExpression("flag && amount >= 1.25",scope))).toBe("(flag && (amount >= 1.25))"))
  test("rejects out of scope names at their span",()=>{
    try { parseExpression("amount > missing",scope); throw Error("expected parse failure") }
    catch (error) { expect(error).toMatchObject({start:9,end:16}) }
  })
})
