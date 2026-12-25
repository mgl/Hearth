module
public import Aeneas
public import Hearth.Client.Types
@[expose] public section
open Aeneas Aeneas.Std Result
set_option linter.dupNamespace false
open hearth_client

/-! What the functions of the standard library do that the code of
`hearth-client` calls and that Aeneas does not know. Written by hand: the
proofs trust them. -/

noncomputable section

/-! ## Orders -/

/-- The first elements that differ decide; a list comes before those that
go on after it. -/
def cmpLists {T : Type _} (cmp : T → T → Result Ordering) :
    List T → List T → Result Ordering
  | [], [] => ok .eq
  | [], _ :: _ => ok .lt
  | _ :: _, [] => ok .gt
  | a :: l, b :: m => do
    let o ← cmp a b
    match o with
    | .eq => cmpLists cmp l m
    | o => ok o

@[rust_fun "core::array::{core::cmp::Ord<[@T; @N]>}::cmp"]
def Array.Insts.CoreCmpOrd.cmp
  {T : Type _} {N : Std.Usize} (inst : core.cmp.Ord T) (a b : Array T N) :
  Result Ordering :=
  cmpLists inst.cmp a.val b.val

@[rust_fun "core::slice::cmp::{core::cmp::Ord<[@T]>}::cmp"]
def Slice.Insts.CoreCmpOrd.cmp
  {T : Type _} (inst : core.cmp.Ord T) (a b : Slice T) : Result Ordering :=
  cmpLists inst.cmp a.val b.val

/-- False comes before true. -/
@[rust_fun "core::cmp::impls::{core::cmp::Ord<bool>}::cmp"]
def Bool.Insts.CoreCmpOrd.cmp (a b : Bool) : Result Ordering :=
  ok (compare a b)

/-! ## Iterators -/

/-- How many elements come before the first that `p` takes. -/
def findFrom {T P : Type _} (inst : core.ops.function.FnMut P T Bool) (p : P) :
    List T → Result (Option ℕ)
  | [] => ok none
  | x :: xs => do
    let (found, p) ← inst.call_mut p x
    if found then ok (some 0)
    else do
      let o ← findFrom inst p xs
      ok (o.map (· + 1))

@[rust_fun
  "core::slice::iter::{core::iter::traits::iterator::Iterator<core::slice::iter::Iter<'a, @T>, &'a @T>}::position"]
def
  core.slice.iter.Iter.Insts.CoreIterTraitsIteratorIteratorSharedAT.position
  {T : Type _} {P : Type _} (inst : core.ops.function.FnMut P T Bool)
  (it : core.slice.iter.Iter T) (p : P) :
  Result ((Option Std.Usize) × (core.slice.iter.Iter T)) := do
  let o ← findFrom inst p (it.slice.val.drop it.i)
  match o with
  | none => ok (none, { it with i := it.slice.val.length })
  | some n => do
    let i ← UScalar.tryMk .Usize n
    ok (some i, { it with i := it.i + n + 1 })

/-! ## Hash sets

That two ids are the same is their equality: `HashSet` wants `Eq` and `Hash` to
agree, which the derived ones of arrays do. -/

/-- Not looked at: the proofs hold whatever the hashes are. -/
@[rust_fun "core::array::{core::hash::Hash<[@T; @N]>}::hash"]
opaque Array.Insts.CoreHashHash.hash
  {T : Type _} {H : Type _} {N : Std.Usize} (hashHashInst : core.hash.Hash T)
  (hashHasherInst : core.hash.Hasher H) (a : Array T N) (h : H) : Result H

@[rust_fun "core::hash::impls::{core::hash::Hash<u8>}::hash"]
opaque U8.Insts.CoreHashHash.hash
  {H : Type _} (HasherInst : core.hash.Hasher H) (x : Std.U8) (h : H) : Result H

@[rust_fun
  "std::hash::random::{core::hash::Hasher<std::hash::random::DefaultHasher>}::finish"]
opaque std.hash.random.DefaultHasher.Insts.CoreHashHasher.finish
  (h : std.hash.random.DefaultHasher) : Result Std.U64

@[rust_fun
  "std::hash::random::{core::hash::Hasher<std::hash::random::DefaultHasher>}::write"]
opaque std.hash.random.DefaultHasher.Insts.CoreHashHasher.write
  (h : std.hash.random.DefaultHasher) (s : Slice Std.U8) :
  Result std.hash.random.DefaultHasher

@[rust_fun
  "std::hash::random::{core::hash::BuildHasher<std::hash::random::RandomState, std::hash::random::DefaultHasher>}::build_hasher"]
opaque
  std.hash.random.RandomState.Insts.CoreHashBuildHasherDefaultHasher.build_hasher
  (s : std.hash.random.RandomState) : Result std.hash.random.DefaultHasher

open Classical in
@[rust_fun
  "std::collections::hash::set::{std::collections::hash::set::HashSet<@T, @S, @A>}::contains"]
def std.collections.hash.set.HashSet.contains
  {T : Type _} {S : Type _} {A : Type _} {Q : Type _} {Clause2_Hasher : Type _}
  (_ : core.cmp.Eq T) (_ : core.hash.Hash T)
  (_ : core.hash.BuildHasher S Clause2_Hasher)
  (borrow : core.borrow.Borrow T Q) (_ : core.hash.Hash Q) (_ : core.cmp.Eq Q)
  (s : std.collections.hash.set.HashSet T S A) (q : Q) : Result Bool :=
  ok (decide (∃ x ∈ s.elems, borrow.borrow x = ok q))

open Classical in
/-- Whether it was not there yet. -/
@[rust_fun
  "std::collections::hash::set::{std::collections::hash::set::HashSet<@T, @S, @A>}::insert"]
def std.collections.hash.set.HashSet.insert
  {T : Type _} {S : Type _} {A : Type _} {Clause2_Hasher : Type _}
  (_ : core.cmp.Eq T) (_ : core.hash.Hash T)
  (_ : core.hash.BuildHasher S Clause2_Hasher)
  (s : std.collections.hash.set.HashSet T S A) (x : T) :
  Result (Bool × (std.collections.hash.set.HashSet T S A)) :=
  ok (decide (x ∉ s.elems), { elems := s.elems ∪ {x} })

open Classical in
/-- Whether it was there. -/
@[rust_fun
  "std::collections::hash::set::{std::collections::hash::set::HashSet<@T, @S, @A>}::remove"]
def std.collections.hash.set.HashSet.remove
  {T : Type _} {S : Type _} {A : Type _} {Q : Type _} {Clause2_Hasher : Type _}
  (_ : core.cmp.Eq T) (_ : core.hash.Hash T)
  (_ : core.hash.BuildHasher S Clause2_Hasher)
  (borrow : core.borrow.Borrow T Q) (_ : core.hash.Hash Q) (_ : core.cmp.Eq Q)
  (s : std.collections.hash.set.HashSet T S A) (q : Q) :
  Result (Bool × (std.collections.hash.set.HashSet T S A)) :=
  ok (decide (∃ x ∈ s.elems, borrow.borrow x = ok q),
    { elems := { x ∈ s.elems | borrow.borrow x ≠ ok q } })

/-! ## Queues -/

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
