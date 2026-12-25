module
public import Aeneas
public import Hearth.Proto.Types
@[expose] public section
open Aeneas Aeneas.Std Result
open hearth_proto

/-! What the functions of the standard library do that `hearth-proto` calls
and Aeneas does not know. Written by hand from their documentation: the
proofs trust them. -/

@[rust_fun
  "core::ops::range::{core::ops::range::RangeBounds<core::ops::range::RangeTo<@T>, @T>}::end_bound"]
def core.ops.range.RangeTo.Insts.CoreOpsRangeRangeBounds.end_bound
  {T : Type _} (r : core.ops.range.RangeTo T) : Result (core.ops.range.Bound T) :=
  ok (.Excluded r.end)

@[rust_fun
  "core::ops::range::{core::ops::range::RangeBounds<core::ops::range::RangeTo<@T>, @T>}::start_bound"]
def core.ops.range.RangeTo.Insts.CoreOpsRangeRangeBounds.start_bound
  {T : Type _} (_ : core.ops.range.RangeTo T) : Result (core.ops.range.Bound T) :=
  ok .Unbounded

/-- `?` on an option. -/
@[rust_fun
  "core::option::{core::ops::try_trait::Try<core::option::Option<@T>>}::branch"]
def core.option.Option.Insts.CoreOpsTry_traitTry.branch
  {T : Type _} (o : Option T) :
  Result (core.ops.control_flow.ControlFlow (Option Never) T) :=
  match o with
  | some x => ok (.Continue x)
  | none => ok (.Break none)

@[rust_fun
  "core::option::{core::ops::try_trait::FromResidual<core::option::Option<@T>, core::option::Option<!>>}::from_residual"]
def
  core.option.Option.Insts.CoreOpsTry_traitFromResidualOptionNever.from_residual
  (T : Type _) (_ : Option Never) : Result (Option T) :=
  ok none

@[rust_fun "core::slice::{[@T]}::first"]
def core.slice.Slice.first {T : Type _} (s : Slice T) : Result (Option T) :=
  ok s.val.head?

@[rust_fun "core::slice::{[@T]}::split_first_chunk"]
def core.slice.Slice.split_first_chunk
  {T : Type _} (N : Std.Usize) (s : Slice T) :
  Result (Option ((Array T N) × (Slice T))) :=
  if h : N.val ≤ s.length then
    ok (some (.from (s.val.take N.val) (by simp; scalar_tac),
      .from (s.val.drop N.val) (by simp; scalar_tac)))
  else ok none

/-- The elements in the range go, and the others close the gap. Panics when
the range starts after its end or ends after the vector's. -/
@[rust_fun "alloc::vec::{alloc::vec::Vec<@T>}::drain"]
def alloc.vec.Vec.drain
  {T : Type _} {A : Type _} {R : Type _} (_ : core.alloc.AllocatorNightly A)
  (bounds : core.ops.range.RangeBounds R Std.Usize)
  (v : alloc.vec.Vec T) (r : R) :
  Result ((alloc.vec.drain.Drain T A) × (alloc.vec.Vec T)) := do
  let start ← bounds.start_bound r
  let stop ← bounds.end_bound r
  let start := match start with
    | .Included i => i.val
    | .Excluded i => i.val + 1
    | .Unbounded => 0
  let stop := match stop with
    | .Included i => i.val + 1
    | .Excluded i => i.val
    | .Unbounded => v.length
  if h : start ≤ stop ∧ stop ≤ v.length then
    ok ((v.val.take stop).drop start,
      .from (v.val.take start ++ v.val.drop stop) (by
        have := v.property
        simp only [List.length_append, List.length_take, List.length_drop]
        omega))
  else fail .panic

@[rust_fun
  "alloc::vec::{core::default::Default<alloc::vec::Vec<@T>>}::default"]
def alloc.vec.Vec.Insts.CoreDefaultDefault.default
  (T : Type _) : Result (alloc.vec.Vec T) :=
  ok (alloc.vec.Vec.new T)
