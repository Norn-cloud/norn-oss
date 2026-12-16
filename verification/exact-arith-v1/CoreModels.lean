import Aeneas


open Aeneas Aeneas.Std Result

def core.num.I128.unsigned_abs (x : Std.I128) : Result Std.U128 :=
  ok ⟨BitVec.ofNat 128 x.val.natAbs⟩

def core.num.I128.checked_neg (x : Std.I128) : Result (Option Std.I128) :=
  ok (if h : -2 ^ (IScalarTy.I128.numBits - 1) ≤ -x.val ∧
      -x.val < 2 ^ (IScalarTy.I128.numBits - 1) then
    some (I128.ofIntCore (-x.val) h) else none)

def core.num.I128.checked_abs (x : Std.I128) : Result (Option Std.I128) :=
  ok (if h : -2 ^ (IScalarTy.I128.numBits - 1) ≤ |x.val| ∧
      |x.val| < 2 ^ (IScalarTy.I128.numBits - 1) then
    some (I128.ofIntCore |x.val| h) else none)

def I64.Insts.CoreConvertTryFromI128TryFromIntError.try_from (x : Std.I128) :
    Result (core.result.Result Std.I64 core.num.error.TryFromIntError) :=
  ok (if h : -2 ^ (IScalarTy.I64.numBits - 1) ≤ x.val ∧
      x.val < 2 ^ (IScalarTy.I64.numBits - 1) then
    core.result.Result.Ok (I64.ofIntCore x.val h) else core.result.Result.Err ())

def core.result.Result.ok {T : Type} {E : Type} (x : core.result.Result T E) :
    Result (Option T) :=
  Aeneas.Std.Result.ok (match x with
    | core.result.Result.Ok v => some v
    | core.result.Result.Err _ => none)

def core.option.Option.ok_or {T : Type} {E : Type} (x : Option T) (err : E) :
    Result (core.result.Result T E) :=
  ok (match x with
    | some v => core.result.Result.Ok v
    | none => core.result.Result.Err err)

def core.option.Option.Insts.CoreOpsTry_traitTry.branch {T : Type} (x : Option T) :
    Result (core.ops.control_flow.ControlFlow (Option core.convert.Infallible) T) :=
  ok (match x with
    | some v => core.ops.control_flow.ControlFlow.Continue v
    | none => core.ops.control_flow.ControlFlow.Break none)

def core.option.Option.Insts.CoreOpsTry_traitFromResidualOptionInfallible.from_residual
    (T : Type) (_residual : Option core.convert.Infallible) : Result (Option T) :=
  ok none


def core.num.I128.pow (x : Std.I128) (n : Std.U32) : Result Std.I128 :=
  if h : -2 ^ (IScalarTy.I128.numBits - 1) ≤ x.val ^ n.val ∧
      x.val ^ n.val < 2 ^ (IScalarTy.I128.numBits - 1) then
    ok (I128.ofIntCore (x.val ^ n.val) h)
  else fail .integerOverflow

def I64.Insts.CoreConvertFromU32.from (x : Std.U32) : Result Std.I64 :=
  if h : -2 ^ (IScalarTy.I64.numBits - 1) ≤ (x.val : ℤ) ∧
      (x.val : ℤ) < 2 ^ (IScalarTy.I64.numBits - 1) then
    ok (I64.ofIntCore x.val h)
  else fail .integerOverflow

def core.num.I64.unsigned_abs (x : Std.I64) : Result Std.U64 :=
  ok ⟨BitVec.ofNat 64 x.val.natAbs⟩

def U32.Insts.CoreConvertTryFromU64TryFromIntError.try_from (x : Std.U64) :
    Result (core.result.Result Std.U32 core.num.error.TryFromIntError) :=
  ok (if x.val < 2 ^ 32 then
    core.result.Result.Ok ⟨BitVec.ofNat 32 x.val⟩ else core.result.Result.Err ())
