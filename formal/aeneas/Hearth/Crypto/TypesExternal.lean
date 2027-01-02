module
public import Aeneas
public import Hearth.Queue
@[expose] public section
open Aeneas Aeneas.Std Result

/-! Types that the code of `hearth-crypto` names and that are not translated. -/

/-- What `[T]::chunks` has left to give, and the size of a chunk. -/
@[rust_type "core::slice::iter::Chunks"]
structure core.slice.iter.Chunks (T : Type _) where
  rest : Slice T
  size : Std.Usize

/-- An ordered map says which value a key has: that it is a tree, and its
order, are not looked at. -/
@[rust_type "alloc::collections::btree::map::BTreeMap"]
structure alloc.collections.btree.map.BTreeMap (K : Type _) (V : Type _) (A : Type _) where
  elems : K → Option V

/-- An AES-256-GCM key: what it makes of a nonce, associated data and a
plaintext. AES-GCM itself is not proved here. The proofs use two facts of it,
true of any key: the tag adds 16 bytes, and two plaintexts sealed with the
same nonce and associated data never give the same ciphertext. -/
structure prims.Aead where
  sealed : List Std.U8 → List Std.U8 → List Std.U8 → List Std.U8
  sealed_length : ∀ n ad m, (sealed n ad m).length = m.length + 16
  sealed_inj : ∀ n ad m m', sealed n ad m = sealed n ad m' → m = m'

/-- There are such functions, so nothing false is assumed. -/
instance : Inhabited prims.Aead where
  default := {
    sealed := fun _ _ m => m ++ List.replicate 16 0#u8
    sealed_length := by simp
    sealed_inj := by simp
  }

/-- An X25519 key pair, and the secret of an ML-KEM exchange: nothing is said
of them. -/
opaque prims.XKeyPair : Type

opaque prims.KemSecret : Type
