/-! # The algebra that IDs and the key of a record rest on

`crates/crypto/src/curve.rs`, `identity.rs` (`id_of`, `id_secret`) and
`devices.rs` (`Root::record`, `record_slot`) compute on the curve of Ed25519.
This file is not a translation of that code: it states, over any group with
numbers that multiply its points, the equalities that the code takes for
granted, and what a second public key under one ID would have to be.

Nothing here is about probabilities: that a hash is unlikely to give the one
number that `second_key_iff` asks for is argued in `formal/README.md`.

No library is imported, Mathlib included: the laws that the proofs use are
the fields of `Curve`, and the integers have them (`instCurveInt`). -/

namespace Hearth.Curve

/-- Numbers `S` (the integers modulo the order of the curve) and points `P`
(the subgroup of prime order), with the laws that the proofs below use. All
of them hold in a commutative group whose elements are multiplied by the
numbers of a commutative ring. -/
class Curve (S P : Type) [Add S] [Sub S] [Mul S] [Add P] [SMul S P] where
  /-- The base point. -/
  G : P
  add_comm : ∀ x y : S, x + y = y + x
  add_assoc : ∀ x y z : S, x + y + z = x + (y + z)
  add_sub : ∀ x y : S, x + y - y = x
  sub_add : ∀ x y : S, x - y + y = x
  mul_add : ∀ h x y : S, h * (x + y) = h * x + h * y
  padd_comm : ∀ A B : P, A + B = B + A
  padd_assoc : ∀ A B C : P, A + B + C = A + (B + C)
  padd_cancel : ∀ A B C : P, A + C = B + C → A = B
  add_smul : ∀ (x y : S) (A : P), (x + y) • A = x • A + y • A
  mul_smul : ∀ (x y : S) (A : P), (x * y) • A = x • (y • A)
  smul_add : ∀ (x : S) (A B : P), x • (A + B) = x • A + x • B

/-- The laws are those of the integers, as numbers and as points: they do
not contradict each other. -/
instance instCurveInt : Curve Int Int where
  G := 1
  add_comm := Int.add_comm
  add_assoc := Int.add_assoc
  add_sub := by intro x y; omega
  sub_add := by intro x y; omega
  mul_add := Int.mul_add
  padd_comm := Int.add_comm
  padd_assoc := Int.add_assoc
  padd_cancel := by intro A B C h; omega
  add_smul := by intro x y A; exact Int.add_mul x y A
  mul_smul := by intro x y A; exact Int.mul_assoc x y A
  smul_add := by intro x A B; exact Int.mul_add x A B

variable {S P : Type} [Add S] [Sub S] [Mul S] [Add P] [SMul S P] [Curve S P]

open Curve

/-- The public key of the secret number `x`: `x·G`. -/
def pub (x : S) : P := x • (G S : P)

/-- `curve::moved`: `A + t·G`. -/
def moved (A : P) (t : S) : P := A + t • (G S : P)

/-- `curve::times`: `h·A`. -/
def times (A : P) (h : S) : P := h • A

/-- Two numbers never have the same public key: so it is when the numbers
are taken modulo the order of `G`. Only the theorems about a second key ask
for it. -/
def Faithful (S P : Type) [Add S] [Sub S] [Mul S] [Add P] [SMul S P] [Curve S P] : Prop :=
  ∀ x y : S, (pub x : P) = pub y → x = y

/-- `(a + t)·G = a·G + t·G`: whoever has the secret number `a` of a key has
that of the key moved by `t` (`Identity::id_secret`). -/
theorem moved_pub (a t : S) : moved (pub a : P) t = pub (a + t) := by
  simp only [moved, pub, add_smul]

/-- And that of the key multiplied by `h`. -/
theorem times_pub (x h : S) : times (pub x : P) h = pub (h * x) := by
  simp only [times, pub, mul_smul]

/-- `h·ID` is the public key of `h·(a + t)`: the key that `Root::record`
signs with is the one that `record_slot` computes from the ID alone. -/
theorem writer (a t h : S) : times (moved (pub a : P) t) h = pub (h * (a + t)) := by
  rw [moved_pub, times_pub]

/-- What checks an Ed25519 signature `(R, s)` of the key `X`, `k` being the
hash of `R`, `X` and the message: `s·G = R + k·X`. -/
def Verifies (X R : P) (k s : S) : Prop := s • (G S : P) = R + k • X

/-- `SigningKey::sign`: with the nonce `r`, the signature `(r·G, r + k·x)`
made with the secret number `x` is one of the key `x·G`, whatever `k` is. So
what `Root::record` signs with `h·(a + t)` is checked with `h·ID`. -/
theorem sign_verifies (x r k : S) : Verifies (pub x : P) (pub r) k (r + k * x) := by
  simp only [Verifies, pub, add_smul, mul_smul]

/-- If `k` did not depend on the key, a signature of `X` would give one of
`X` moved by any `t`: `(R, s + k·t)`. Ed25519 hashes the key into `k`, which
is why it does not (the variant `related` of `record.pv` takes that away). -/
theorem moved_signature (X R : P) (k s t : S) (h : Verifies X R k s) :
    Verifies (moved X t) R k (s + k * t) := by
  simp only [Verifies, moved, add_smul, mul_smul, smul_add] at *
  rw [h, padd_assoc (S := S)]

/-- Two signatures with one nonce tell the secret number: `s + k'·x` and
`s' + k·x` are the same number, so `(k - k')·x = s - s'`. A key therefore
needs nonces that no other use of its secret makes: `Root::record` derives
those of the writer key apart. -/
theorem one_nonce (hf : Faithful S P) (x k k' s s' : S) (R : P)
    (h : Verifies (pub x : P) R k s) (h' : Verifies (pub x : P) R k' s') :
    s + k' * x = s' + k * x := by
  apply hf
  simp only [Verifies, pub, add_smul, mul_smul] at *
  rw [h, h', padd_assoc (S := S), padd_assoc (S := S), padd_comm (S := S) (k • x • (G S : P))]

/-- A key moved by two numbers gives one point only if they are the same:
for a key, one number at most gives a given ID. -/
theorem one_number (hf : Faithful S P) (A : P) (t t' : S)
    (h : moved A t = moved A t') : t = t' := by
  apply hf
  simp only [moved] at h
  rw [padd_comm (S := S) A, padd_comm (S := S) A] at h
  exact padd_cancel (S := S) _ _ _ h

/-- The key `a'·G` moved by `t'` gives the ID of the key `a·G` moved by `t`
if and only if `t'` is `a + t - a'`. -/
theorem same_id_iff (hf : Faithful S P) (a t a' t' : S) :
    moved (pub a' : P) t' = moved (pub a) t ↔ t' = a + t - a' := by
  rw [moved_pub, moved_pub]
  constructor
  · intro h
    have e : t' + a' = a + t := by rw [add_comm (P := P)]; exact hf _ _ h
    rw [← e, add_sub (P := P)]
  · intro h
    rw [h, add_comm (P := P), sub_add (P := P)]

/-- `identity::id_of`, where `H A c` is the number that the hash gives for
the Ed25519 key `A` and the hash `c` of all that the ID stands for. -/
def idOf {C : Type} (H : P → C → S) (A : P) (c : C) : P := moved A (H A c)

/-- A second public key under an ID is a fixed point of the hash. The keys
`(a'·G, c')` have the ID of `(a·G, c)` if and only if the hash of `a'·G` and
`c'` is the number `n - a'`, where `n` is the secret number of that ID: a
number that follows from the key `a'·G` itself, chosen before it is hashed.
Knowing `a`, `a'` and `n`, as a quantum computer would, changes nothing to
what the hash has to be. -/
theorem second_key_iff {C : Type} (hf : Faithful S P) (H : P → C → S) (a a' : S) (c c' : C) :
    idOf H (pub a' : P) c' = idOf H (pub a) c ↔
      H (pub a') c' = a + H (pub a) c - a' :=
  same_id_iff hf a (H (pub a) c) a' (H (pub a') c')

end Hearth.Curve
