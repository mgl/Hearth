module
public import Aeneas
public import Clos.Crypto.Types
@[expose] public section
open Aeneas Aeneas.Std Result
set_option linter.dupNamespace false
open clos_crypto

/-! What the functions do that the code of `clos-crypto` calls and that are
not translated: some of the standard library, which Aeneas does not know, and
the cryptographic primitives. Written by hand: the proofs trust them. -/

@[rust_fun
  "core::option::{core::cmp::PartialEq<core::option::Option<@T>, core::option::Option<@T>>}::eq"]
def core.option.Option.Insts.CoreCmpPartialEqOption.eq
  {T : Type _} (inst : core.cmp.PartialEq T T) (a b : Option T) : Result Bool :=
  match a, b with
  | some a, some b => inst.eq a b
  | none, none => ok true
  | _, _ => ok false

@[rust_fun "core::option::{core::option::Option<@T>}::unwrap_or_default"]
def core.option.Option.unwrap_or_default
  {T : Type _} (inst : core.default.Default T) (o : Option T) : Result T :=
  match o with
  | some x => ok x
  | none => inst.default

@[rust_fun "core::option::{core::option::Option<@T>}::filter"]
def core.option.Option.filter
  {T : Type _} {P : Type _} (inst : core.ops.function.FnOnce P T Bool)
  (o : Option T) (p : P) : Result (Option T) :=
  match o with
  | none => ok none
  | some x => do
    let keep ← inst.call_once p x
    ok (if keep then some x else none)

/-- Nothing comes before something. -/
@[rust_fun
  "core::option::{core::cmp::PartialOrd<core::option::Option<@T>, core::option::Option<@T>>}::partial_cmp"]
def core.option.Option.Insts.CoreCmpPartialOrdOption.partial_cmp
  {T : Type _} (inst : core.cmp.PartialOrd T T) (a b : Option T) :
  Result (Option Ordering) :=
  match a, b with
  | some a, some b => inst.partial_cmp a b
  | some _, none => ok (some .gt)
  | none, some _ => ok (some .lt)
  | none, none => ok (some .eq)

@[rust_fun "core::option::{core::cmp::Ord<core::option::Option<@T>>}::cmp"]
def core.option.Option.Insts.CoreCmpOrd.cmp
  {T : Type _} (inst : core.cmp.Ord T) (a b : Option T) : Result Ordering :=
  match a, b with
  | some a, some b => inst.cmp a b
  | some _, none => ok .gt
  | none, some _ => ok .lt
  | none, none => ok .eq

/-- The next chunk: the last one is what is left. -/
@[rust_fun
  "core::slice::iter::{core::iter::traits::iterator::Iterator<core::slice::iter::Chunks<'a, @T>, &'a [@T]>}::next"]
def
  core.slice.iter.Chunks.Insts.CoreIterTraitsIteratorIteratorSharedASlice.next
  {T : Type _} (c : core.slice.iter.Chunks T) :
  Result ((Option (Slice T)) × (core.slice.iter.Chunks T)) :=
  if c.rest.val = [] then ok (none, c)
  else ok (some (.from (c.rest.val.take c.size.val) (by
      have := c.rest.property; simp only [List.length_take]; scalar_tac)),
    { c with rest := .from (c.rest.val.drop c.size.val) (by
      have := c.rest.property; simp only [List.length_drop]; scalar_tac) })

/-- Panics when chunks are to have no element. -/
@[rust_fun "core::slice::{[@T]}::chunks"]
def core.slice.Slice.chunks
  {T : Type _} (s : Slice T) (size : Std.Usize) : Result (core.slice.iter.Chunks T) :=
  if size.val = 0 then fail .panic else ok { rest := s, size }

@[rust_fun "alloc::vec::{alloc::vec::Vec<@T>}::pop"]
def alloc.vec.Vec.pop
  {T : Type _} (_A : Type _) (v : alloc.vec.Vec T) :
  Result ((Option T) × (alloc.vec.Vec T)) :=
  ok (v.val.getLast?, .from v.val.dropLast (by
    have := v.property; simp only [List.length_dropLast]; scalar_tac))

/-! ## Slices -/

@[rust_fun "core::array::{core::borrow::Borrow<[@T; @N], [@T]>}::borrow"]
def Array.Insts.CoreBorrowBorrowSlice.borrow
  {T : Type _} {N : Std.Usize} (a : Array T N) : Result (Slice T) :=
  ok a.to_slice

@[rust_fun "core::borrow::{core::borrow::Borrow<&'0 @T, @T>}::borrow"]
def Shared0T.Insts.CoreBorrowBorrow.borrow {T : Type _} (x : T) : Result T := ok x

/-- The first `N` elements, if there are as many. -/
@[rust_fun "core::slice::{[@T]}::first_chunk"]
def core.slice.Slice.first_chunk
  {T : Type _} (N : Std.Usize) (s : Slice T) : Result (Option (Array T N)) :=
  if h : N.val ≤ s.val.length then
    ok (some (Array.make N (s.val.take N.val) (by simp only [List.length_take]; omega)))
  else ok none

/-- One after the other. Panics when that is more than memory can hold. -/
@[rust_fun
  "alloc::slice::{alloc::slice::Concat<[@V], @T, alloc::vec::Vec<@T>>}::concat"]
def Slice.Insts.AllocSliceConcatTVec.concat
  {T : Type _} {V : Type _} (_ : core.clone.Clone T)
  (borrow : core.borrow.Borrow V (Slice T)) (s : Slice V) :
  Result (alloc.vec.Vec T) := do
  let parts ← s.val.mapM borrow.borrow
  let all := (parts.map (·.val)).flatten
  if h : all.length ≤ Usize.max then ok (alloc.vec.Vec.from all h) else fail .panic

@[rust_fun "alloc::slice::{[@T]}::concat"]
def alloc.slice.Slice.concat
  {T : Type _} {Item : Type _} {Clause0_Output : Type _}
  (inst : alloc.slice.Concat (Slice T) Item Clause0_Output) (s : Slice T) :
  Result Clause0_Output :=
  inst.concat s

/-! ## Ordered maps

That two keys are the same is their equality: `BTreeMap` wants `Ord` to agree
with it, which that of integers does. -/

open Classical in
/-- The key of the map that `q` stands for, if there is one. -/
noncomputable def alloc.collections.btree.map.BTreeMap.key
  {K : Type _} {V : Type _} {A : Type _} {Q : Type _}
  (borrow : core.borrow.Borrow K Q)
  (m : alloc.collections.btree.map.BTreeMap K V A) (q : Q) : Option K :=
  if h : ∃ k, (m.elems k).isSome ∧ borrow.borrow k = ok q then some h.choose else none

open Classical in
/-- The same map, but for the value of `k`. -/
noncomputable def alloc.collections.btree.map.BTreeMap.update
  {K : Type _} {V : Type _} {A : Type _}
  (m : alloc.collections.btree.map.BTreeMap K V A) (k : K) (v : Option V) :
  alloc.collections.btree.map.BTreeMap K V A :=
  { elems := fun k' => if k' = k then v else m.elems k' }

@[rust_fun
  "alloc::collections::btree::map::{alloc::collections::btree::map::BTreeMap<@K, @V, @A>}::get"]
noncomputable def alloc.collections.btree.map.BTreeMap.get
  {K : Type _} {V : Type _} {A : Type _} {Q : Type _}
  (_ : core.alloc.AllocatorClone A) (borrow : core.borrow.Borrow K Q)
  (_ : core.cmp.Ord K) (_ : core.cmp.Ord Q)
  (m : alloc.collections.btree.map.BTreeMap K V A) (q : Q) :
  Result (Option V) :=
  ok ((m.key borrow q).bind m.elems)

/-- Gives the value that the key had. -/
@[rust_fun
  "alloc::collections::btree::map::{alloc::collections::btree::map::BTreeMap<@K, @V, @A>}::insert"]
noncomputable def alloc.collections.btree.map.BTreeMap.insert
  {K : Type _} {V : Type _} {A : Type _}
  (_ : core.alloc.AllocatorClone A) (_ : core.cmp.Ord K)
  (m : alloc.collections.btree.map.BTreeMap K V A) (k : K) (v : V) :
  Result ((Option V) × (alloc.collections.btree.map.BTreeMap K V A)) :=
  ok (m.elems k, m.update k (some v))

/-- Gives the value that the key had. -/
@[rust_fun
  "alloc::collections::btree::map::{alloc::collections::btree::map::BTreeMap<@K, @V, @A>}::remove"]
noncomputable def alloc.collections.btree.map.BTreeMap.remove
  {K : Type _} {V : Type _} {A : Type _} {Q : Type _}
  (_ : core.alloc.AllocatorClone A) (borrow : core.borrow.Borrow K Q)
  (_ : core.cmp.Ord K) (_ : core.cmp.Ord Q)
  (m : alloc.collections.btree.map.BTreeMap K V A) (q : Q) :
  Result ((Option V) × (alloc.collections.btree.map.BTreeMap K V A)) :=
  match m.key borrow q with
  | none => ok (none, m)
  | some k => ok (m.elems k, m.update k none)

/-! ## Of this crate -/

/-- `kept` of `sender_key.rs`, which finds with `position` and a closure: the
key of the first entry with that number, which is taken out. -/
def sender_key.kept
  (q : alloc.collections.vec_deque.VecDeque (Std.U32 × (Array Std.U8 32#usize))
    alloc.alloc.Global) (n : Std.U32) :
  Result ((Option (Array Std.U8 32#usize)) ×
    (alloc.collections.vec_deque.VecDeque (Std.U32 × (Array Std.U8 32#usize))
      alloc.alloc.Global)) :=
  match q.elems.val.find? (fun e => e.1 = n) with
  | none => ok (none, q)
  | some e => ok (some e.2,
      { elems := alloc.vec.Vec.from (q.elems.val.eraseP (fun e => e.1 = n)) (by
          have := List.length_eraseP_le (p := fun e : Std.U32 × (Array Std.U8 32#usize) => e.1 = n)
            (l := q.elems.val)
          scalar_tac) })

/-! ## Cryptography -/

@[rust_fun "zeroize::{zeroize::Zeroize<@Z>}::zeroize"]
def zeroize.Zeroize.Blanket.zeroize
  {Z : Type _} (inst : zeroize.DefaultIsZeroes Z) (_ : Z) : Result Z :=
  inst.coredefaultDefaultInst.default

@[rust_fun "zeroize::{zeroize::Zeroize<[@Z; @N]>}::zeroize"]
def Array.Insts.ZeroizeZeroize.zeroize
  {Z : Type _} {N : Std.Usize} (inst : zeroize.Zeroize Z) (a : Array Z N) :
  Result (Array Z N) := do
  let l ← List.mapM_with_length inst.zeroize a.val
  ok (.from l.val (by have := l.property; have := a.property; simp_all))

set_option linter.style.nameCheck false in
@[rust_fun
  "zeroize::__internal::{zeroize::__internal::AssertZeroize<@T>}::zeroize_or_on_drop"]
def zeroize.__internal.AssertZeroize.Blanket.zeroize_or_on_drop
  {T : Type _} (inst : zeroize.Zeroize T) (x : T) : Result T :=
  inst.zeroize x

/-- `same` of `prims.rs`: whether these are the same bytes. That it takes as
long wherever they differ is not said here. -/
def prims.same (a b : Slice Std.U8) : Result Bool := ok (decide (a.val = b.val))

/-- SHA-256 and HMAC-SHA-256: functions of their bytes, of which nothing
else is said. -/
opaque prims.sha256Of : List (List Std.U8) → Array Std.U8 32#usize

def prims.sha256 (parts : Slice (Slice Std.U8)) : Result (Array Std.U8 32#usize) :=
  ok (prims.sha256Of (parts.val.map (·.val)))

opaque prims.hmac256Of : List Std.U8 → List Std.U8 → Array Std.U8 32#usize

def prims.hmac256 (key data : Slice Std.U8) : Result (Array Std.U8 32#usize) :=
  ok (prims.hmac256Of key.val data.val)

/-- What a message key opens, or that it does not: a function of the key,
the associated data and the bytes, of which nothing else is said. -/
instance : Inhabited (core.result.Result (alloc.vec.Vec Std.U8) CryptoError) :=
  ⟨.Err .Decrypt⟩

opaque prims.opened : List Std.U8 → List Std.U8 → List Std.U8 →
  core.result.Result (alloc.vec.Vec Std.U8) CryptoError

def prims.open_with_message_key (key : Array Std.U8 32#usize) (aad sealed : Slice Std.U8) :
  Result (core.result.Result (alloc.vec.Vec Std.U8) CryptoError) :=
  ok (prims.opened key.val aad.val sealed.val)

/-- Which function a key stands for is not said: proofs hold for any. -/
opaque prims.Aead.ofKey : List Std.U8 → prims.Aead

def prims.Aead.new (key : Array Std.U8 32#usize) : Result prims.Aead :=
  ok (.ofKey key.val)

/-- The bytes that HKDF derives, of which nothing is said. -/
opaque prims.hkdfByte : List Std.U8 → List Std.U8 → List Std.U8 → Nat → Std.U8

def prims.hkdf (salt ikm info out : Slice Std.U8) : Result (Slice Std.U8) :=
  ok (.from ((List.range out.length).map (prims.hkdfByte salt.val ikm.val info.val)) (by
    have := out.property; simp only [List.length_map, List.length_range]; scalar_tac))

/-- Seals `buf` in place. -/
def prims.Aead.seal (k : prims.Aead) (nonce : Array Std.U8 12#usize)
  (aad : Slice Std.U8) (buf : alloc.vec.Vec Std.U8) : Result (alloc.vec.Vec Std.U8) :=
  if h : buf.length + 16 ≤ Usize.max then
    ok (.from (k.sealed nonce.val aad.val buf.val) (by rw [k.sealed_length]; exact h))
  else fail .panic

/-- Opens exactly what was sealed with the same key, nonce and associated
data. Whether someone without the key can make such bytes is for the ProVerif
models (`files.pv`), and rests on AES-GCM. -/
noncomputable def prims.Aead.open_to_vec (k : prims.Aead) (nonce : Array Std.U8 12#usize)
  (aad sealed : Slice Std.U8) :
  Result (core.result.Result (alloc.vec.Vec Std.U8) CryptoError) :=
  open Classical in
  if h : ∃ m, k.sealed nonce.val aad.val m = sealed.val then
    ok (.Ok (.from h.choose (by
      have h1 := k.sealed_length nonce.val aad.val h.choose
      rw [h.choose_spec] at h1
      have := sealed.property
      omega)))
  else ok (.Err .Decrypt)
