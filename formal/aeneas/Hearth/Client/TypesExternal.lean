module
public import Aeneas
@[expose] public section
open Aeneas Aeneas.Std Result

/-! Types of the standard library that the code of `hearth-client` names and
that Aeneas does not know. Written by hand: the proofs trust them. -/

/-- A hash set is a set: how it is laid out by hashes is not looked at. -/
@[rust_type "std::collections::hash::set::HashSet"]
structure std.collections.hash.set.HashSet (T : Type _) (S : Type _) (A : Type _) where
  elems : Set T

@[rust_type "std::hash::random::RandomState"]
def std.hash.random.RandomState : Type := Unit

@[rust_type "std::hash::random::DefaultHasher"]
def std.hash.random.DefaultHasher : Type := Unit

/-- Its elements, the front first. -/
@[rust_type "alloc::collections::vec_deque::VecDeque"]
structure alloc.collections.vec_deque.VecDeque (T : Type _) (A : Type _) where
  elems : alloc.vec.Vec T
