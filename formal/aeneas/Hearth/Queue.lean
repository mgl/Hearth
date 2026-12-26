module
public import Aeneas
@[expose] public section
open Aeneas Aeneas.Std Result
set_option linter.dupNamespace false

/-! The queues of the standard library (`VecDeque`), which Aeneas does not
know. Written by hand: the proofs trust them. -/

/-- Its elements, the front first. -/
@[rust_type "alloc::collections::vec_deque::VecDeque"]
structure alloc.collections.vec_deque.VecDeque (T : Type _) (A : Type _) where
  elems : alloc.vec.Vec T

@[rust_fun
  "alloc::collections::vec_deque::{core::default::Default<alloc::collections::vec_deque::VecDeque<@T, alloc::alloc::Global>>}::default"]
def alloc.collections.vec_deque.VecDequeTGlobal.Insts.CoreDefaultDefault.default
  (T : Type _) :
  Result (alloc.collections.vec_deque.VecDeque T alloc.alloc.Global) :=
  ok { elems := alloc.vec.Vec.new T }

/-- Whether an element is equal to `x`, looking from the front. -/
def anyEq {T : Type _} (inst : core.cmp.PartialEq T T) (x : T) : List T → Result Bool
  | [] => ok false
  | y :: l => do
    let found ← inst.eq y x
    if found then ok true else anyEq inst x l

@[rust_fun
  "alloc::collections::vec_deque::{alloc::collections::vec_deque::VecDeque<@T, @A>}::contains"]
def alloc.collections.vec_deque.VecDeque.contains
  {T : Type _} {A : Type _} (inst : core.cmp.PartialEq T T)
  (q : alloc.collections.vec_deque.VecDeque T A) (x : T) : Result Bool :=
  anyEq inst x q.elems.val

@[rust_fun
  "alloc::collections::vec_deque::{alloc::collections::vec_deque::VecDeque<@T, @A>}::len"]
def alloc.collections.vec_deque.VecDeque.len
  {T : Type _} {A : Type _} (q : alloc.collections.vec_deque.VecDeque T A) :
  Result Std.Usize :=
  ok q.elems.len

@[rust_fun
  "alloc::collections::vec_deque::{alloc::collections::vec_deque::VecDeque<@T, @A>}::pop_front"]
def alloc.collections.vec_deque.VecDeque.pop_front
  {T : Type _} {A : Type _} (q : alloc.collections.vec_deque.VecDeque T A) :
  Result ((Option T) × (alloc.collections.vec_deque.VecDeque T A)) :=
  ok (q.elems.val.head?,
    { elems := alloc.vec.Vec.from q.elems.val.tail (by
        simp only [List.length_tail]; scalar_tac) })

@[rust_fun
  "alloc::collections::vec_deque::{alloc::collections::vec_deque::VecDeque<@T, @A>}::push_back"]
def alloc.collections.vec_deque.VecDeque.push_back
  {T : Type _} {A : Type _} (q : alloc.collections.vec_deque.VecDeque T A) (x : T) :
  Result (alloc.collections.vec_deque.VecDeque T A) := do
  let elems ← alloc.vec.Vec.push q.elems x
  ok { elems }
