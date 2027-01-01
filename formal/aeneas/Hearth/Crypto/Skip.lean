import Hearth.Crypto.Funs
import Hearth.Crypto.Chain

/-! The keys of the messages that did not come yet, in a session of two
devices (`crates/crypto/src/ratchet.rs`, `skip`): how far a message may be
ahead, and what is kept for those before it. -/

open Aeneas Aeneas.Std Result Hearth hearth_crypto
open hearth_crypto.sender_key (Key nextKey msgKey kdf_ck_eq keysFrom keysFrom_mem ok_of_spec
  last_push_full last_push_room)

namespace hearth_crypto.ratchet

abbrev Queue := alloc.collections.vec_deque.VecDeque (Key × U32 × Key) alloc.alloc.Global

/-- The keys that are kept: the key of the other side that their chain is of,
the number of the message, and its key. -/
def view (q : Queue) : List (Key × ℕ × Key) := q.elems.val.map (fun e => (e.1, e.2.1.val, e.2.2))

/-- The keys of `n` messages in a row of the chain of `dhr`, from the chain
key `k`. -/
def kept (dhr k : Key) (first n : ℕ) : List (Key × ℕ × Key) :=
  (keysFrom k first n).map (fun e => (dhr, e.1, e.2))

theorem kept_succ (dhr k : Key) (first n : ℕ) :
    kept dhr k first (n + 1) = (dhr, first, msgKey k) :: kept dhr (nextKey k) (first + 1) n := rfl

attribute [local irreducible] last

/-- What the loop of `skip` does: the keys of the messages skipped are kept,
the last 2,000 of them. -/
theorem skip_loop_spec (iter : core.ops.range.Range U32) (q : Queue) (ck dhr : Key)
    (h : q.elems.val.length ≤ 2000) :
    skip_loop iter q ck dhr ⦃ (q' : Queue) (ck' : Key) =>
      ck' = nextKey^[iter.end.val - iter.start.val] ck ∧
      view q' = last 2000 (view q ++ kept dhr ck iter.start.val (iter.end.val - iter.start.val)) ⦄ := by
  unfold skip_loop
  by_cases hlt : iter.start.val < iter.end.val
  · step with core.iter.range.IteratorRange.next_U32_some_spec as ⟨o1, iter1, ho, hs, he⟩
    subst ho
    simp only [kdf_ck_eq, bind_ok]
    have hmax : (2001 : ℕ) < Usize.max := by scalar_tac
    obtain ⟨v, ev, hv⟩ : ∃ v, q.elems.push (dhr, iter.start, msgKey ck) = ok v ∧
        v.val = q.elems.val ++ [(dhr, iter.start, msgKey ck)] := by
      have := alloc.vec.Vec.push_spec q.elems (dhr, iter.start, msgKey ck) (by omega)
      cases e : q.elems.push (dhr, iter.start, msgKey ck) <;> simp_all
    have hlen : v.val.length = q.elems.val.length + 1 := by simp [hv]
    have hn : iter.end.val - iter.start.val = (iter1.end.val - iter1.start.val) + 1 := by
      rw [he, hs]; omega
    have hkeys : ∀ (q2 : Queue),
        q2.elems.val = last 2000 (q.elems.val ++ [(dhr, iter.start, msgKey ck)]) →
        last 2000 (view q2 ++ kept dhr (nextKey ck) iter1.start.val (iter1.end.val - iter1.start.val))
          = last 2000 (view q ++ kept dhr ck iter.start.val (iter.end.val - iter.start.val)) := by
      intro q2 h2
      have : view q2 = last 2000 (view q ++ [(dhr, iter.start.val, msgKey ck)]) := by
        simp only [view, h2, last, List.map_drop, List.map_append, List.map_cons, List.map_nil,
          List.length_map, List.length_append]
        rfl
      rw [this, last_append, hn, kept_succ, hs, List.append_assoc]; rfl
    simp only [uncurry_apply_pair, alloc.collections.vec_deque.VecDeque.push_back, ev, bind_ok,
      alloc.collections.vec_deque.VecDeque.len]
    by_cases hfull : q.elems.val.length = 2000
    · have hc : v.len > MAX_SKIPPED_STORED := by simp only [MAX_SKIPPED_STORED]; scalar_tac
      rw [ite_eq_left hc]
      simp only [alloc.collections.vec_deque.VecDeque.pop_front, bind_ok]
      have hpush := last_push_full (dhr, iter.start, msgKey ck) hfull
      refine WP.spec_mono (skip_loop_spec iter1 _ (nextKey ck) dhr
        (by simp only [alloc.vec.Vec.from_val, List.length_tail]; omega)) ?_
      rintro ⟨q', ck'⟩ ⟨ha, hq⟩
      exact ⟨by rw [ha, hn, Function.iterate_succ_apply],
        by rw [hq]; exact hkeys _ (by rw [alloc.vec.Vec.from_val, hv]; exact hpush)⟩
    · have hc : ¬ v.len > MAX_SKIPPED_STORED := by simp only [MAX_SKIPPED_STORED]; scalar_tac
      rw [ite_eq_right hc]
      have hpush := last_push_room (n := 2000) (l := q.elems.val) (dhr, iter.start, msgKey ck)
        (by omega)
      refine WP.spec_mono (skip_loop_spec iter1 ⟨v⟩ (nextKey ck) dhr
        (by show v.val.length ≤ 2000; omega)) ?_
      rintro ⟨q', ck'⟩ ⟨ha, hq⟩
      exact ⟨by rw [ha, hn, Function.iterate_succ_apply], by rw [hq]; exact hkeys ⟨v⟩ (hv.trans hpush)⟩
  · step with core.iter.range.IteratorRange.next_U32_none_spec as ⟨o1, iter1, ho, hs⟩
    subst ho
    have e : iter.end.val - iter.start.val = 0 := by omega
    simp only [WP.spec_ok, e, Function.iterate_zero, id_eq, kept, keysFrom, List.map_nil,
      List.append_nil]
    exact ⟨rfl, (last_of_le (by simpa [view] using h)).symm⟩
termination_by iter.end.val - iter.start.val
decreasing_by all_goals (rw [he]; omega)

/-- What `skip` does, for any session that keeps 2,000 keys at most and any
number: it never panics. -/
theorem skip_spec (r : Ratchet) (upto : U32) (few : r.skipped.elems.val.length ≤ 2000) :
    ∃ res r', skip r upto = ok (res, r') ∧
      match r.ckr, r.dhr with
      | none, _ => res = .Ok () ∧ r' = r
      | some ck, dhr =>
        if upto.val ≤ r.nr.val then res = .Ok () ∧ r' = r
        else if r.nr.val + 1000 < upto.val then res = .Err .TooManySkipped ∧ r' = r
        else match dhr with
          | none => res = .Err .Internal ∧ r' = r
          | some dhr => res = .Ok () ∧
            r' = { r with
              nr := upto, ckr := some (nextKey^[upto.val - r.nr.val] ck), skipped := r'.skipped } ∧
            view r'.skipped = last 2000 (view r.skipped ++ kept dhr ck r.nr.val (upto.val - r.nr.val)) := by
  unfold skip
  cases hck : r.ckr with
  | none => exact ⟨_, _, rfl, rfl, rfl⟩
  | some ck =>
    simp only
    by_cases hle : upto.val ≤ r.nr.val
    · rw [ite_eq_left (by scalar_tac)]
      simp only [hle, ↓reduceIte]
      exact ⟨_, _, rfl, rfl, rfl⟩
    rw [ite_eq_right (by scalar_tac)]
    simp only [hle, ↓reduceIte]
    obtain ⟨i, hi, hiv, _⟩ := ok_of_spec (UScalar.sub_spec (x := upto) (y := r.nr) (by omega))
    simp only [hi, bind_ok]
    by_cases hfar : r.nr.val + 1000 < upto.val
    · rw [ite_eq_left (by simp only [MAX_SKIP]; scalar_tac)]
      simp only [hfar, ↓reduceIte]
      exact ⟨_, _, rfl, rfl, rfl⟩
    rw [ite_eq_right (by simp only [MAX_SKIP]; scalar_tac)]
    simp only [hfar, ↓reduceIte]
    cases hd : r.dhr with
    | none =>
      exact ⟨.Err .Internal, r, by
        simp [core.option.Option.ok_or, core.result.Result.Insts.CoreOpsTry.branch,
          core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual,
          core.convert.FromSame.from], rfl, rfl⟩
    | some dhr =>
      obtain ⟨⟨vd, ck1⟩, hloop, hck1, hvd⟩ := ok_of_spec
        (skip_loop_spec { start := r.nr, «end» := upto } r.skipped ck dhr few)
      dsimp only at hck1 hvd
      refine ⟨.Ok (), { r with ckr := some ck1, nr := upto, skipped := vd }, by
        simp [core.option.Option.ok_or, core.result.Result.Insts.CoreOpsTry.branch, hloop, hd],
        rfl, ?_, hvd⟩
      simp [hd, hck1]

/-- Whatever the number asked for, `skip` leaves 2,000 keys at most, and the
session never goes back to a number that it passed. -/
theorem skip_bounds (r : Ratchet) (upto : U32) (few : r.skipped.elems.val.length ≤ 2000) :
    ∃ res r', skip r upto = ok (res, r') ∧ r'.skipped.elems.val.length ≤ 2000 ∧
      r.nr.val ≤ r'.nr.val ∧ r'.nr.val ≤ r.nr.val + 1000 ∧
      (res = .Ok () → r.ckr ≠ none → upto.val ≤ r'.nr.val) := by
  obtain ⟨res, r', h, hm⟩ := skip_spec r upto few
  refine ⟨res, r', h, ?_⟩
  cases hck : r.ckr with
  | none =>
    rw [hck] at hm
    obtain ⟨_, hr⟩ := hm
    rw [hr]
    exact ⟨few, Nat.le_refl _, by omega, fun _ h => absurd rfl h⟩
  | some ck =>
    rw [hck] at hm
    simp only at hm
    split at hm
    · next hle =>
      obtain ⟨_, rfl⟩ := hm
      exact ⟨few, Nat.le_refl _, by omega, fun _ _ => hle⟩
    split at hm
    · obtain ⟨h1, rfl⟩ := hm
      exact ⟨few, Nat.le_refl _, by omega, fun h _ => by rw [h1] at h; cases h⟩
    cases hd : r.dhr with
    | none =>
      rw [hd] at hm
      obtain ⟨h1, rfl⟩ := hm
      exact ⟨few, Nat.le_refl _, by omega, fun h _ => by rw [h1] at h; cases h⟩
    | some dhr =>
      rw [hd] at hm
      obtain ⟨_, hr, hv⟩ := hm
      have hnr : r'.nr = upto := by rw [hr]
      have h1 : (view r'.skipped).length ≤ 2000 := by rw [hv]; exact length_last _ _
      refine ⟨by simpa [view] using h1, by rw [hnr]; omega, by rw [hnr]; omega, fun _ _ => by rw [hnr]⟩

end hearth_crypto.ratchet
