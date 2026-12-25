module
public import Hearth.Bytes
public import Hearth.Proto.Funs
@[expose] public section
open Aeneas Aeneas.Std Result Hearth
open hearth_proto

/-! The records of `crates/proto/src/record.rs`: however the bytes are cut on
their way, the parser gives the records that were encoded. -/

namespace hearth_proto.record

/-- The length that two bytes give. -/
def len (a b : U8) : ℕ := (core.num.U16.from_be_bytes (Array.make 2#usize [a, b])).val

/-- What the bytes hold: the whole records, and the bytes left after them. -/
def decode : List U8 → List (U8 × List U8) × List U8
  | kind :: a :: b :: t =>
    if len a b ≤ t.length then
      let (rs, rest) := decode (t.drop (len a b))
      ((kind, t.take (len a b)) :: rs, rest)
    else ([], kind :: a :: b :: t)
  | l => ([], l)
termination_by l => l.length
decreasing_by simp [List.length_drop]; omega

/-- A record on the wire: its kind, its length and its payload. -/
def wire (r : U8 × List U8) : List U8 :=
  r.1 :: ((core.num.U16.to_be_bytes ⟨BitVec.ofNat 16 r.2.length⟩).val ++ r.2)

theorem decode_wire (r : U8 × List U8) (h : r.2.length ≤ 65535) (t : List U8) :
    decode (wire r ++ t) = (r :: (decode t).1, (decode t).2) := by
  obtain ⟨a, b, hab⟩ : ∃ a b, (core.num.U16.to_be_bytes ⟨BitVec.ofNat 16 r.2.length⟩).val
      = [a, b] := List.length_eq_two.1 (by simp)
  have hl : len a b = r.2.length := by
    have e : Array.make 2#usize [a, b] = core.num.U16.to_be_bytes ⟨BitVec.ofNat 16 r.2.length⟩ := by
      rw [Array.eq_iff, hab]; rfl
    rw [len, e, u16_back]
    simp only [UScalar.val]
    exact Nat.mod_eq_of_lt (by omega)
  rw [wire, hab]
  simp only [List.cons_append, List.nil_append]
  rw [decode, ite_eq_left (by simp [hl])]
  simp [hl]

/-- Every record that was encoded comes out, and nothing else. -/
theorem decode_wires (rs : List (U8 × List U8)) (h : ∀ r ∈ rs, r.2.length ≤ 65535) :
    decode (rs.flatMap wire) = (rs, []) := by
  induction rs with
  | nil => simp [decode]
  | cons r rs ih =>
    rw [List.flatMap_cons, decode_wire r (h r (by simp)), ih (fun r hr => h r (by simp [hr]))]

/-- Decoding what came so far, then the rest with what was left. -/
theorem decode_append (a b : List U8) :
    decode (a ++ b) = ((decode a).1 ++ (decode ((decode a).2 ++ b)).1,
      (decode ((decode a).2 ++ b)).2) := by
  fun_induction decode a with
  | case1 kind x y t h rs rest hd ih =>
    simp only [hd] at ih
    rw [List.cons_append, List.cons_append, List.cons_append, decode]
    rw [ite_eq_left (by simp; omega), List.drop_append_of_le_length h,
      List.take_append_of_le_length h, ih]
    simp
  | case2 => simp
  | case3 => simp

/-- What is left holds no whole record. -/
theorem decode_rest (a : List U8) :
    decode (decode a).2 = ([], (decode a).2) ∧ (decode a).2.length ≤ a.length := by
  fun_induction decode a with
  | case1 kind x y t h rs rest hd ih =>
    simp only [hd] at ih
    refine ⟨ih.1, ?_⟩
    have := ih.2
    simp only [List.length_drop] at this
    simp only [List.length_cons]
    omega
  | case2 kind x y t h => exact ⟨by rw [decode, ite_eq_right h], le_refl _⟩
  | case3 l h => exact ⟨by rw [decode]; exact h, le_refl _⟩

/-- `encode` appends the record. -/
theorem encode_spec (kind : U8) (payload : Slice U8) (out : alloc.vec.Vec U8)
    (h : payload.length ≤ 65535) (hl : out.length + 3 + payload.length ≤ Usize.max) :
    encode kind payload out ⦃ (out' : alloc.vec.Vec U8) =>
      out'.val = out.val ++ wire (kind, payload.val) ⦄ := by
  unfold encode
  have hmax : MAX ⦃ (m : Usize) => m.val = 65535 ⦄ := by
    unfold MAX
    simp only [WP.spec_ok]
    rw [UScalar.cast_val_eq]
    have := System.Platform.numBits_eq
    rcases this with h | h <;> simp [UScalarTy.numBits, h, core.num.U16.MAX, U16.rMax]
  step with hmax as ⟨i1, hi1⟩
  step
  step as ⟨out1, h1⟩
  have l1 : out1.length = out.length + 1 := by simp [alloc.vec.Vec.length, h1]
  step as ⟨i3, hi3⟩
  step with Hearth.to16_spec as ⟨a, ha⟩
  step as ⟨s, hs⟩
  have ls : s.val = a.val := by rw [hs]; simp [Array.to_slice]
  have hsl : s.val.length = 2 := by simp [ls]
  step as ⟨out2, h2⟩
  have l2 : out2.length = out.length + 3 := by
    simp only [alloc.vec.Vec.length] at l1 ⊢
    rw [h2, List.length_append]; omega
  step as ⟨out3, h3⟩
  have e : i3 = ⟨BitVec.ofNat 16 payload.val.length⟩ := by
    apply UScalar.eq_of_val_eq
    rw [hi3, UScalar.cast_val_eq]
    show payload.len.val % 2 ^ 16 = (BitVec.ofNat 16 payload.val.length).toNat
    simp
  rw [h3, h2, h1, ls, ha, e]
  simp [wire]

/-- The bytes that the parser holds and did not give yet. -/
def pending (p : Parser) : List U8 := p.buf.val.drop p.pos.val

def Valid (p : Parser) : Prop := p.pos.val ≤ p.buf.length

theorem drain_spec (v : alloc.vec.Vec U8) (n : Usize) (h : n.val ≤ v.length) :
    alloc.vec.Vec.drain alloc.alloc.Global.Insts.CoreAllocAllocatorNightly
      (core.ops.range.RangeTo.Insts.CoreOpsRangeRangeBounds Usize) v { «end» := n }
      ⦃ _ (v' : alloc.vec.Vec U8) => v'.val = v.val.drop n.val ⦄ := by
  unfold alloc.vec.Vec.drain
  simp only [core.ops.range.RangeTo.Insts.CoreOpsRangeRangeBounds.start_bound,
    core.ops.range.RangeTo.Insts.CoreOpsRangeRangeBounds.end_bound, bind_ok]
  rw [dite_eq_left ⟨by omega, h⟩]
  simp [WP.uncurry']

/-- `push` adds the bytes to those that wait. -/
theorem push_spec (p : Parser) (bytes : Slice U8) (hv : Valid p)
    (h : (pending p).length + bytes.length ≤ Usize.max) :
    p.push bytes ⦃ (p' : Parser) => Valid p' ∧ pending p' = pending p ++ bytes.val ⦄ := by
  unfold Parser.push
  unfold Valid at hv
  step with drain_spec as ⟨d, v, hd⟩
  step as ⟨v1, h1⟩
  · rw [alloc.vec.Vec.length, hd]; exact h
  · refine ⟨by simp [Valid], ?_⟩
    simp only [pending, h1, hd]
    simp

/-- `next` gives the first record of the bytes that wait, if it is whole, and
otherwise changes nothing. -/
theorem next_spec (p : Parser) (hv : Valid p) :
    Parser.Insts.CoreIterTraitsIteratorIteratorPairU8VecU8.next p ⦃ o p' =>
      Valid p' ∧ match o with
      | none => p' = p ∧ decode (pending p) = ([], pending p)
      | some (kind, payload) => (pending p').length < (pending p).length ∧
          decode (pending p) =
            ((kind, payload.val) :: (decode (pending p')).1, (decode (pending p')).2) ⦄ := by
  unfold Parser.Insts.CoreIterTraitsIteratorIteratorPairU8VecU8.next
  unfold Valid at hv
  have hh : HEADER.val = 3 := by simp [global_simps]
  simp only [alloc.vec.Vec.index, core.slice.Slice.get]
  step as ⟨rest, hrest, hrl⟩
  · exact hv
  have hrest : rest.val = pending p := hrest
  simp only [core.slice.index.SliceIndexRangeToUsizeSlice.get]
  by_cases h3 : 3 ≤ rest.length
  · rw [ite_eq_left (by scalar_tac)]
    simp only [bind_ok, core.option.Option.Insts.CoreOpsTry_traitTry.branch]
    obtain ⟨k, a, b, t, ht⟩ : ∃ k a b t, rest.val = k :: a :: b :: t := by
      match hr : rest.val with
      | k :: a :: b :: t => exact ⟨k, a, b, t, rfl⟩
      | [] | [_] | [_, _] => simp [Slice.length, hr] at h3
    step as ⟨i, hi⟩
    step as ⟨i1, hi1⟩
    step with Hearth.from16_spec as ⟨i2, hi2⟩
    step as ⟨n, hn⟩
    have hi : i = a := by rw [hi]; simp [ht, hh, List.slice]
    have hi1 : i1 = b := by rw [hi1]; simp [ht, hh, List.slice]
    have hnl : n.val = len a b := by
      rw [hn, UScalar.cast_val_eq, len, hi2, hi, hi1]
      apply Nat.mod_eq_of_lt
      scalar_tac
    have hlt : len a b < 65536 := by rw [len]; scalar_tac
    step as ⟨i3, hi3⟩
    simp only [core.slice.index.SliceIndexRangeUsizeSlice.get]
    have hrl' : rest.length = 3 + t.length := by simp [Slice.length, ht]; omega
    by_cases hfit : len a b ≤ t.length
    · rw [ite_eq_left (by constructor <;> scalar_tac)]
      simp only [bind_ok]
      step as ⟨payload, hpl⟩
      have hbuf : p.pos.val + 3 + len a b ≤ p.buf.length := by
        change rest.length = p.buf.length - p.pos.val at hrl
        omega
      have hmax := p.buf.property
      step as ⟨i4, hi4⟩
      step as ⟨i5, hi5⟩
      have h5 : i5 = k := by rw [hi5]; simp [ht, hh, List.slice]
      have hpend : pending { buf := p.buf, pos := i4 } = t.drop (len a b) := by
        have : pending p = k :: a :: b :: t := by rw [← hrest, ht]
        simp only [pending] at this ⊢
        rw [hi4, hi3, hh, hnl, ← List.drop_drop, this, ← List.drop_drop]
        rfl
      have hpay : payload.val = t.take (len a b) := by
        show payload.slice.val = _
        rw [← hpl]
        simp [List.slice, hi3, hh, hnl, ht]
      refine ⟨by simp only [Valid]; omega, ?_, ?_⟩
      · rw [hpend, ← hrest, ht]; simp; omega
      · rw [hpend, ← hrest, ht, decode, ite_eq_left hfit, h5, hpay]
    · rw [ite_eq_right (by scalar_tac)]
      simp only [bind_ok, WP.spec_ok,
        core.option.Option.Insts.CoreOpsTry_traitFromResidualOptionNever.from_residual]
      refine ⟨hv, rfl, ?_⟩
      rw [← hrest, ht, decode, ite_eq_right hfit]
  · rw [ite_eq_right (by scalar_tac)]
    simp only [bind_ok, core.option.Option.Insts.CoreOpsTry_traitTry.branch,
      core.option.Option.Insts.CoreOpsTry_traitFromResidualOptionNever.from_residual, WP.spec_ok]
    refine ⟨hv, rfl, ?_⟩
    rw [← hrest]
    match hr : rest.val with
    | k :: a :: b :: t => simp [Slice.length, hr] at h3
    | [] | [_] | [_, _] => simp [decode]

/-- All that the parser gives before it waits for more bytes. -/
def drain (p : Parser) : Result (List (U8 × List U8) × Parser) := do
  let (o, p) ← Parser.Insts.CoreIterTraitsIteratorIteratorPairU8VecU8.next p
  match o with
  | none => ok ([], p)
  | some (kind, payload) => do
    let (rs, p) ← drain p
    ok ((kind, payload.val) :: rs, p)
partial_fixpoint

/-- What a connection does: it gives each piece that comes to the parser, and
takes the records it has. -/
def receive (p : Parser) : List (Slice U8) → Result (List (U8 × List U8))
  | [] => ok []
  | piece :: pieces => do
    let p ← p.push piece
    let (rs, p) ← drain p
    let more ← receive p pieces
    ok (rs ++ more)

theorem drain_all (p : Parser) (hv : Valid p) :
    drain p ⦃ rs p' => Valid p' ∧ decode (pending p) = (rs, pending p') ⦄ := by
  unfold drain
  step with next_spec p hv as ⟨o, p1, hv1, h1⟩
  match o, h1 with
  | none, h1 =>
    obtain ⟨rfl, h1⟩ := h1
    simpa [WP.uncurry'] using ⟨hv, h1⟩
  | some (kind, payload), h1 =>
    obtain ⟨hlt, h1⟩ := h1
    simp only
    step with drain_all p1 hv1 as ⟨rs, p2, hv2, h2⟩
    refine ⟨hv2, ?_⟩
    rw [h1, h2]
termination_by (pending p).length

theorem receive_spec (pieces : List (Slice U8)) : ∀ (p : Parser), Valid p →
    (pending p ++ pieces.flatMap (·.val)).length ≤ Usize.max →
    decode (pending p) = ([], pending p) →
    receive p pieces ⦃ rs => rs = (decode (pending p ++ pieces.flatMap (·.val))).1 ⦄ := by
  induction pieces with
  | nil => intro p _ _ h; simp [receive, h]
  | cons piece pieces ih =>
    intro p hv hl hp
    simp only [List.flatMap_cons, List.length_append] at hl
    unfold receive
    step with push_spec as ⟨p1, hv1, h1⟩
    step with drain_all p1 hv1 as ⟨rs, p2, hv2, h2⟩
    have hr := decode_rest (pending p1)
    rw [h2, h1, List.length_append] at hr
    simp only at hr
    step with ih p2 hv2 (by simp only [List.length_append]; omega) hr.1 as ⟨more, hm⟩
    have := decode_append (pending p1) (pieces.flatMap (·.val))
    rw [h2] at this
    rw [hm, List.flatMap_cons, ← List.append_assoc, ← h1, this]

/-- However the bytes of some records are cut into pieces on their way,
the parser gives these records, whole and in order, and never panics. -/
theorem any_split (rs : List (U8 × List U8)) (h : ∀ r ∈ rs, r.2.length ≤ 65535)
    (pieces : List (Slice U8)) (hp : pieces.flatMap (·.val) = rs.flatMap wire)
    (hl : (rs.flatMap wire).length ≤ Usize.max) :
    (do let p ← Parser.Insts.CoreDefaultDefault.default; receive p pieces)
      ⦃ got => got = rs ⦄ := by
  have hd : Parser.Insts.CoreDefaultDefault.default ⦃ (p : Parser) =>
      Valid p ∧ pending p = [] ⦄ := by
    simp [Parser.Insts.CoreDefaultDefault.default, alloc.vec.Vec.Insts.CoreDefaultDefault.default,
      Valid, pending, core.default.DefaultUsize.default]
    rfl
  step with hd as ⟨p, hv, he⟩
  step with receive_spec pieces p hv (by rw [he, hp]; exact hl) (by rw [he]; simp [decode])
    as ⟨got, hg⟩
  rw [hg, he, List.nil_append, hp, decode_wires rs h]

end hearth_proto.record
