import Clos.Crypto.Funs
import Clos.Crypto.Taken
import Clos.Crypto.Pad
import Clos.Last
import Clos.Bytes

/-! The chain of keys of a sender in a group, as a reader has it
(`crates/crypto/src/sender_key.rs`, `step`): the key of a message is taken
once, whatever comes and in whatever order, and it is the key that the sender
has for that number.

`kept`, which `step` calls to find a key that it kept, is not translated
(`position` with a closure): `FunsExternal.lean` says what it does. Of
HMAC-SHA-256, SHA-256 and AES-GCM nothing is assumed. `GroupKeyStore`, which
finds the chain of a message in a hash map and replaces it when the message
opened, is not translated either: `take` says what it does with a chain.

No message has the last number that 32 bits hold: the chain counts one past
each message that it takes. One that claims that number is refused before
anything changes (`last_refused`), so the theorems hold for every message. -/

open Aeneas Aeneas.Std Result Clos clos_crypto

namespace clos_crypto.sender_key

abbrev Key := Array U8 32#usize

/-- The chain key after this one, and the key of the message of this one. -/
def nextKey (k : Key) : Key := prims.hmac256Of k.val [2#u8]

def msgKey (k : Key) : Key := prims.hmac256Of k.val [1#u8]

theorem kdf_ck_eq (k : Key) : ratchet.kdf_ck k = ok (nextKey k, msgKey k) := by
  unfold ratchet.kdf_ck
  simp [lift, prims.hmac256, nextKey, msgKey, Array.to_slice, Array.make]

/-- `hearth-group-v2`. -/
def LABEL : List U8 :=
  [104#u8, 101#u8, 97#u8, 114#u8, 116#u8, 104#u8, 45#u8, 103#u8, 114#u8, 111#u8, 117#u8, 112#u8,
    45#u8, 118#u8, 50#u8]

/-- What a message is bound to. -/
def aadOf (group : Array U8 16#usize) (sender : Key) (chain iteration : U32) : List U8 :=
  LABEL ++ group.val ++ sender.val ++
    (core.num.U32.to_be_bytes chain).val ++ (core.num.U32.to_be_bytes iteration).val

theorem aad_eq (group : Array U8 16#usize) (sender : Key) (chain iteration : U32) :
    ∃ v, aad group sender chain iteration = ok v ∧ v.val = aadOf group sender chain iteration := by
  unfold aad
  simp only [lift, Array.to_slice, Array.make, alloc.slice.Slice.concat,
    Slice.Insts.AllocSliceConcatTVec.concat, Shared0T.Insts.CoreBorrowBorrow.borrow, bind_ok,
    Slice.from_val, Array.from_val, List.mapM_cons, List.mapM_nil, pure]
  simp
  rw [dite_eq_left (by scalar_tac)]
  exact ⟨_, rfl, by simp [aadOf, LABEL]⟩

/-- Two messages are bound to the same bytes only if they are of the same
group, sender, chain and number. -/
theorem aad_inj {g g' : Array U8 16#usize} {s s' : Key} {c c' i i' : U32}
    (h : aadOf g s c i = aadOf g' s' c' i') : g = g' ∧ s = s' ∧ c = c' ∧ i = i' := by
  unfold aadOf at h
  obtain ⟨h, hi⟩ := List.append_inj h (by simp)
  obtain ⟨h, hc⟩ := List.append_inj h (by simp)
  obtain ⟨h, hs⟩ := List.append_inj h (by simp)
  have hg := List.append_cancel_left h
  exact ⟨(Array.eq_iff _ _).2 hg, (Array.eq_iff _ _).2 hs,
    by simpa using congrArg core.num.U32.from_be_bytes ((Array.eq_iff _ _).2 hc),
    by simpa using congrArg core.num.U32.from_be_bytes ((Array.eq_iff _ _).2 hi)⟩

theorem digest_eq (m : GroupMessage) : ∃ d, m.digest = ok d := by
  unfold GroupMessage.digest GroupMessage.aad
  obtain ⟨v, hv, _⟩ := aad_eq m.group m.sender m.chain_id m.iteration
  simp [hv, lift, prims.sha256]

theorem tag_eq (t : Tagger) (device : Key) : ∃ g, t.tag device = ok g := by
  unfold Tagger.tag
  simp only [lift, Array.to_slice, Array.make, alloc.slice.Slice.concat,
    Slice.Insts.AllocSliceConcatTVec.concat, Array.Insts.CoreBorrowBorrowSlice.borrow, bind_ok,
    Slice.from_val, Array.from_val, List.mapM_cons, List.mapM_nil, pure]
  simp
  rw [dite_eq_left (by scalar_tac)]
  simp only [bind_ok, prims.hmac256, core.slice.Slice.first_chunk]
  rw [dite_eq_left (by simp)]
  simp [core.option.Option.unwrap]

abbrev Queue := alloc.collections.vec_deque.VecDeque (U32 × Key) alloc.alloc.Global

/-- The numbers of the keys that are kept, and these keys. -/
def view (q : Queue) : List (ℕ × Key) := q.elems.val.map (fun e => (e.1.val, e.2))

/-- The keys of `n` messages in a row, the first of which has the number
`first`, from the chain key `k`. -/
def keysFrom (k : Key) (first : ℕ) : ℕ → List (ℕ × Key)
  | 0 => []
  | n + 1 => (first, msgKey k) :: keysFrom (nextKey k) (first + 1) n

theorem keysFrom_mem {k : Key} {first n : ℕ} {e : ℕ × Key} (h : e ∈ keysFrom k first n) :
    first ≤ e.1 ∧ e.1 < first + n := by
  induction n generalizing k first with
  | zero => simp [keysFrom] at h
  | succ n ih =>
    rcases List.mem_cons.mp h with rfl | h
    · exact ⟨Nat.le_refl _, by omega⟩
    · have := ih h; omega

theorem keysFrom_nodup (k : Key) (first n : ℕ) : ((keysFrom k first n).map (·.1)).Nodup := by
  induction n generalizing k first with
  | zero => simp [keysFrom]
  | succ n ih =>
    simp only [keysFrom, List.map_cons, List.nodup_cons]
    refine ⟨?_, ih _ _⟩
    intro hm
    obtain ⟨e, he, h1⟩ := List.mem_map.mp hm
    have := (keysFrom_mem he).1
    omega

/-- A memory of `n` elements that takes one more. -/
theorem last_push_full {α : Type _} {n : ℕ} {l : List α} (x : α) (h : l.length = n) :
    (l ++ [x]).tail = last n (l ++ [x]) := by
  rw [last, List.length_append, List.length_singleton, h, Nat.add_sub_cancel_left, List.drop_one]

theorem last_push_room {α : Type _} {n : ℕ} {l : List α} (x : α) (h : l.length < n) :
    l ++ [x] = last n (l ++ [x]) :=
  (last_of_le (by simp only [List.length_append, List.length_singleton]; omega)).symm

attribute [local irreducible] last

/-- What the loop of `step` does: the keys of the messages that did not come
are kept, the last 500 of them. -/
theorem step_loop_spec (iter : core.ops.range.Range U32) (a : Key) (q : Queue)
    (h : q.elems.val.length ≤ 500) :
    step_loop iter a q ⦃ (a' : Key) (q' : Queue) =>
      a' = nextKey^[iter.end.val - iter.start.val] a ∧
      view q' = last 500 (view q ++ keysFrom a iter.start.val (iter.end.val - iter.start.val)) ⦄ := by
  unfold step_loop
  by_cases hlt : iter.start.val < iter.end.val
  · step with core.iter.range.IteratorRange.next_U32_some_spec as ⟨o1, iter1, ho, hs, he⟩
    subst ho
    simp only [kdf_ck_eq, bind_ok]
    have hmax : (501 : ℕ) < Usize.max := by scalar_tac
    obtain ⟨v, ev, hv⟩ : ∃ v, q.elems.push (iter.start, msgKey a) = ok v ∧
        v.val = q.elems.val ++ [(iter.start, msgKey a)] := by
      have := alloc.vec.Vec.push_spec q.elems (iter.start, msgKey a) (by omega)
      cases e : q.elems.push (iter.start, msgKey a) <;> simp_all
    have hlen : v.val.length = q.elems.val.length + 1 := by simp [hv]
    have hn : iter.end.val - iter.start.val = (iter1.end.val - iter1.start.val) + 1 := by
      rw [he, hs]; omega
    have hkeys : ∀ (q2 : Queue), q2.elems.val = last 500 (q.elems.val ++ [(iter.start, msgKey a)]) →
        last 500 (view q2 ++ keysFrom (nextKey a) iter1.start.val (iter1.end.val - iter1.start.val))
          = last 500 (view q ++ keysFrom a iter.start.val (iter.end.val - iter.start.val)) := by
      intro q2 h2
      have : view q2 = last 500 (view q ++ [(iter.start.val, msgKey a)]) := by
        simp only [view, h2, last, List.map_drop, List.map_append, List.map_cons, List.map_nil,
          List.length_map, List.length_append]
        rfl
      rw [this, last_append, hn, keysFrom, hs, List.append_assoc]; rfl
    simp only [uncurry_apply_pair, alloc.collections.vec_deque.VecDeque.push_back, ev, bind_ok,
      alloc.collections.vec_deque.VecDeque.len]
    by_cases hfull : q.elems.val.length = 500
    · have hc : v.len > MAX_SKIPPED := by simp only [MAX_SKIPPED]; scalar_tac
      rw [ite_eq_left hc]
      simp only [alloc.collections.vec_deque.VecDeque.pop_front, bind_ok]
      have hpush := last_push_full (iter.start, msgKey a) hfull
      refine WP.spec_mono (step_loop_spec iter1 (nextKey a) _
        (by simp only [alloc.vec.Vec.from_val, List.length_tail]; omega)) ?_
      rintro ⟨a', q'⟩ ⟨ha, hq⟩
      exact ⟨by rw [ha, hn, Function.iterate_succ_apply],
        by rw [hq]; exact hkeys _ (by rw [alloc.vec.Vec.from_val, hv]; exact hpush)⟩
    · have hc : ¬ v.len > MAX_SKIPPED := by simp only [MAX_SKIPPED]; scalar_tac
      rw [ite_eq_right hc]
      have hpush := last_push_room (n := 500) (l := q.elems.val) (iter.start, msgKey a) (by omega)
      refine WP.spec_mono (step_loop_spec iter1 (nextKey a) ⟨v⟩ (by show v.val.length ≤ 500; omega)) ?_
      rintro ⟨a', q'⟩ ⟨ha, hq⟩
      exact ⟨by rw [ha, hn, Function.iterate_succ_apply], by rw [hq]; exact hkeys ⟨v⟩ (hv.trans hpush)⟩
  · step with core.iter.range.IteratorRange.next_U32_none_spec as ⟨o1, iter1, ho, hs⟩
    subst ho
    have e : iter.end.val - iter.start.val = 0 := by omega
    simp only [WP.spec_ok, e, Function.iterate_zero, id_eq, keysFrom, List.append_nil]
    exact ⟨rfl, (last_of_le (by simpa [view] using h)).symm⟩
termination_by iter.end.val - iter.start.val
decreasing_by all_goals (rw [he]; omega)

theorem zero_spec (k : Key) :
    Array.Insts.ZeroizeZeroize.zeroize
      (zeroize.Zeroize.Blanket U8.Insts.ZeroizeDefaultIsZeroes) k ⦃ _ => True ⦄ := by
  unfold Array.Insts.ZeroizeZeroize.zeroize
  refine WP.spec_bind (List.mapM_with_length_spec (post := fun _ _ => True) ?_) (by simp)
  intro i hi
  simp [zeroize.Zeroize.Blanket.zeroize]

/-- The last number that 32 bits hold. -/
theorem last_val : LAST.val = U32.max := by
  unfold LAST; simp [core.num.U32.MAX, U32.max, U32.rMax, U32.numBits]

/-- What the message `m` gives with the key `k`: what that key opens, without
its padding, or that it opens nothing. -/
def Opens (k : Key) (m : GroupMessage)
    (r : core.result.Result (alloc.vec.Vec U8) CryptoError) : Prop :=
  match prims.opened k.val (aadOf m.group m.sender m.chain_id m.iteration) m.ciphertext.val with
  | .Ok pt => prims.unpad pt = ok r
  | .Err e => r = .Err e

/-- The keys that are kept are of messages before the next one, one for each
number, and 500 at most. -/
structure Good (c : RecvChain) : Prop where
  before : ∀ e ∈ view c.skipped, e.1 < c.iteration.val
  once : ((view c.skipped).map (·.1)).Nodup
  few : c.skipped.elems.val.length ≤ 500

/-- What a function gives, when it is known to give something. -/
theorem ok_of_spec {α : Type _} {m : Result α} {p : α → Prop} (h : m ⦃ x => p x ⦄) :
    ∃ x, m = ok x ∧ p x := by
  cases e : m <;> simp_all

theorem eraseP_eq_filter {α : Type _} (p : α → Bool) (l : List α) (nd : l.Nodup)
    (h : ∀ x ∈ l, ∀ y ∈ l, p x = true → p y = true → x = y) :
    l.eraseP p = l.filter (fun x => !p x) := by
  induction l with
  | nil => rfl
  | cons a l ih =>
    have nd' := List.nodup_cons.mp nd
    by_cases hp : p a = true
    · rw [List.eraseP_cons_of_pos hp, List.filter_cons_of_neg (by simp [hp])]
      refine (List.filter_eq_self.mpr fun x hx => ?_).symm
      by_contra hpx
      have := h x (List.mem_cons_of_mem _ hx) a (by simp) (by simpa using hpx) hp
      exact nd'.1 (this ▸ hx)
    · rw [List.eraseP_cons_of_neg hp, List.filter_cons_of_pos (by simp [hp]),
        ih nd'.2 fun x hx y hy => h x (List.mem_cons_of_mem _ hx) y (List.mem_cons_of_mem _ hy)]

/-- What `kept` gives: the key with that number, which is kept no more; the
others are. -/
theorem kept_eq (q : Queue) (n : U32) (once : ((view q).map (·.1)).Nodup) :
    (sender_key.kept q n = ok (none, q) ∧ ∀ e ∈ view q, e.1 ≠ n.val) ∨
    ∃ k q', sender_key.kept q n = ok (some k, q') ∧ (n.val, k) ∈ view q ∧
      view q' = (view q).filter (fun e => decide (e.1 ≠ n.val)) := by
  unfold sender_key.kept
  cases hf : q.elems.val.find? (fun e => e.1 = n) with
  | none =>
    refine Or.inl ⟨rfl, fun e he hn => ?_⟩
    obtain ⟨x, hx, rfl⟩ := List.mem_map.mp he
    have := List.find?_eq_none.mp hf x hx
    exact this (by simpa using UScalar.eq_of_val_eq hn)
  | some e =>
    have hm := List.mem_of_find?_eq_some hf
    have hp : e.1 = n := by simpa using List.find?_some hf
    refine Or.inr ⟨e.2, _, rfl, ?_, ?_⟩
    · exact List.mem_map.mpr ⟨e, hm, by rw [hp]⟩
    · have once' : (q.elems.val.map (fun e : U32 × Key => e.1.val)).Nodup := by
        simpa [view, List.map_map, Function.comp_def] using once
      have hinj : ∀ x ∈ q.elems.val, ∀ y ∈ q.elems.val, x.1 = y.1 → x = y :=
        fun x hx y hy hxy => List.inj_on_of_nodup_map once' hx hy (congrArg (·.val) hxy)
      have nd : q.elems.val.Nodup := List.Nodup.of_map _ once'
      simp only [view, alloc.vec.Vec.from_val]
      rw [eraseP_eq_filter _ _ nd (fun x hx y hy px py =>
        hinj x hx y hy (by simp at px py; rw [px, py])), List.filter_map]
      congr 1
      apply List.filter_congr
      intro x _
      simp only [Function.comp, decide_not, Bool.not_eq_eq_eq_not, Bool.not_not, decide_eq_decide]
      constructor
      · intro h1; rw [h1]
      · intro h1; exact UScalar.eq_of_val_eq h1

/-- What `step` did with the message `m`. -/
def Moves (c : RecvChain) (m : GroupMessage)
    (r : core.result.Result (alloc.vec.Vec U8) CryptoError) (c' : RecvChain) : Prop :=
  (r = .Err .BadSignature ∧ c' = c) ∨
  (m.iteration.val = U32.max ∧ r = .Err .Malformed ∧ c' = c) ∨
  (m.iteration.val < c.iteration.val ∧ (∀ e ∈ view c.skipped, e.1 ≠ m.iteration.val) ∧
    r = .Err .Duplicate ∧ c' = c) ∨
  (m.iteration.val < c.iteration.val ∧ ∃ k, (m.iteration.val, k) ∈ view c.skipped ∧
    Opens k m r ∧ c'.iteration = c.iteration ∧ c'.chain_key = c.chain_key ∧
    view c'.skipped = (view c.skipped).filter (fun e => decide (e.1 ≠ m.iteration.val))) ∨
  (c.iteration.val + 2000 < m.iteration.val ∧ r = .Err .TooManySkipped ∧ c' = c) ∨
  (c.iteration.val ≤ m.iteration.val ∧ m.iteration.val ≤ c.iteration.val + 2000 ∧
    Opens (msgKey (nextKey^[m.iteration.val - c.iteration.val] c.chain_key)) m r ∧
    c'.iteration.val = m.iteration.val + 1 ∧
    c'.chain_key = nextKey^[m.iteration.val - c.iteration.val + 1] c.chain_key ∧
    view c'.skipped = last 500 (view c.skipped ++
      keysFrom c.chain_key c.iteration.val (m.iteration.val - c.iteration.val)))

/-- The end of `step`, with the key of the message. -/
theorem finish_eq (k : Key) (m : GroupMessage) (ad : alloc.vec.Vec U8)
    (had : ad.val = aadOf m.group m.sender m.chain_id m.iteration) (c' : RecvChain) :
    ∃ r, (do
      let r1 ← prims.open_with_message_key k ad.deref m.ciphertext.deref
      let _ ← Array.Insts.ZeroizeZeroize.zeroize
        (zeroize.Zeroize.Blanket U8.Insts.ZeroizeDefaultIsZeroes) k
      let cf1 ← core.result.Result.Insts.CoreOpsTry.branch r1
      match cf1 with
      | core.ops.control_flow.ControlFlow.Continue val1 => do
        let r2 ← prims.unpad val1
        ok (r2, c')
      | core.ops.control_flow.ControlFlow.Break residual => do
        let r2 ←
          core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual
            (alloc.vec.Vec U8) (core.convert.FromSame CryptoError) residual
        ok (r2, c')) = ok (r, c') ∧ Opens k m r := by
  obtain ⟨z, hz, _⟩ := ok_of_spec (zero_spec k)
  simp only [prims.open_with_message_key, bind_ok, hz, Opens, alloc.vec.Vec.deref, had]
  cases ho : prims.opened k.val (aadOf m.group m.sender m.chain_id m.iteration) m.ciphertext.val with
  | Ok pt =>
    obtain ⟨r, hr, _⟩ := ok_of_spec (clos_crypto.prims.unpad_spec pt)
    exact ⟨r, by simp [ho, core.result.Result.Insts.CoreOpsTry.branch, hr], hr⟩
  | Err e =>
    exact ⟨.Err e, by
      simp [ho, core.result.Result.Insts.CoreOpsTry.branch,
        core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual], rfl⟩

theorem step_spec (c : RecvChain) (me : Key) (t : Tagged) (g : Good c) :
    ∃ r c', step c me t = ok (r, c') ∧ Good c' ∧ Moves c t.message r c' := by
  unfold step
  obtain ⟨d, hd⟩ := digest_eq t.message
  obtain ⟨tag, htag⟩ := tag_eq { key := c.reader_key, message := d } me
  obtain ⟨ad, had, hadv⟩ := aad_eq t.message.group t.message.sender t.message.chain_id
    t.message.iteration
  simp only [hd, htag, bind_ok, lift, prims.same, GroupMessage.aad, had]
  by_cases htg : (Array.to_slice tag).val = (Array.to_slice t.tag).val
  swap
  · rw [ite_eq_right (by simpa using htg)]
    exact ⟨_, _, rfl, g, Or.inl ⟨rfl, rfl⟩⟩
  rw [ite_eq_left (by simpa using htg)]
  by_cases room : t.message.iteration = LAST
  · rw [ite_eq_left room]
    exact ⟨_, _, rfl, g, Or.inr (Or.inl ⟨by rw [room, last_val], rfl, rfl⟩)⟩
  rw [ite_eq_right room]
  replace room : t.message.iteration.val < U32.max := by
    have h1 : t.message.iteration.val ≠ LAST.val := fun h => room (UScalar.eq_of_val_eq h)
    have h2 : t.message.iteration.val ≤ U32.max := by scalar_tac
    rw [last_val] at h1
    omega
  by_cases hlt : t.message.iteration.val < c.iteration.val
  · rw [ite_eq_left (by scalar_tac)]
    rcases kept_eq c.skipped t.message.iteration g.once with ⟨hk, hno⟩ | ⟨k, q', hk, hin, hq'⟩
    · simp only [hk, bind_ok, uncurry_apply_pair, core.option.Option.ok_or,
        core.result.Result.Insts.CoreOpsTry.branch,
        core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual,
        core.convert.FromSame.from]
      exact ⟨.Err .Duplicate, c, by simp, g, Or.inr (Or.inr (Or.inl ⟨hlt, hno, rfl, rfl⟩))⟩
    · simp only [hk, bind_ok, uncurry_apply_pair, core.option.Option.ok_or,
        core.result.Result.Insts.CoreOpsTry.branch]
      obtain ⟨r, hr, hop⟩ := finish_eq k t.message ad hadv { c with skipped := q' }
      refine ⟨r, _, hr, ⟨?_, ?_, ?_⟩,
        Or.inr (Or.inr (Or.inr (Or.inl ⟨hlt, k, hin, hop, rfl, rfl, hq'⟩)))⟩
      · intro e he
        rw [hq'] at he
        exact g.before e (List.mem_of_mem_filter he)
      · show ((view q').map (·.1)).Nodup
        rw [hq']
        exact g.once.sublist (List.Sublist.map _ List.filter_sublist)
      · have h1 : (view q').length ≤ (view c.skipped).length := by
          rw [hq']; exact List.length_filter_le _ _
        have h2 := g.few
        simp only [view, List.length_map] at h1
        exact h1.trans h2
  · rw [ite_eq_right (by scalar_tac)]
    obtain ⟨i, hi, hiv, _⟩ := ok_of_spec
      (UScalar.sub_spec (x := t.message.iteration) (y := c.iteration) (by omega))
    simp only [hi, bind_ok]
    by_cases hfar : c.iteration.val + 2000 < t.message.iteration.val
    · rw [ite_eq_left (by simp only [MAX_FORWARD]; scalar_tac)]
      exact ⟨_, _, rfl, g, Or.inr (Or.inr (Or.inr (Or.inr (Or.inl ⟨hfar, rfl, rfl⟩))))⟩
    · rw [ite_eq_right (by simp only [MAX_FORWARD]; scalar_tac)]
      obtain ⟨⟨a2, vd⟩, hloop, ha2, hvd⟩ := ok_of_spec
        (step_loop_spec { start := c.iteration, «end» := t.message.iteration } c.chain_key
          c.skipped g.few)
      obtain ⟨i1, hi1, hi1v⟩ := ok_of_spec
        (UScalar.add_spec (x := t.message.iteration) (y := 1#u32) (by scalar_tac))
      simp only [hloop, bind_ok, uncurry_apply_pair, kdf_ck_eq, hi1]
      dsimp only at ha2 hvd
      obtain ⟨r, hr, hop⟩ := finish_eq (msgKey a2) t.message ad hadv
        { c with iteration := i1, chain_key := nextKey a2, skipped := vd }
      have hmem : ∀ e ∈ view vd, e.1 < t.message.iteration.val := by
        intro e he
        rw [hvd] at he
        rcases List.mem_append.mp (mem_of_mem_last he) with h1 | h1
        · have := g.before e h1; omega
        · have := (keysFrom_mem h1).2; omega
      refine ⟨r, _, hr, ⟨?_, ?_, ?_⟩, Or.inr (Or.inr (Or.inr (Or.inr (Or.inr
        ⟨by omega, by omega, ha2 ▸ hop, by simpa using hi1v, ?_, hvd⟩))))⟩
      · intro e he
        have := hmem e he
        show e.1 < i1.val
        rw [hi1v]; omega
      · show ((view vd).map (·.1)).Nodup
        rw [hvd, last]
        refine List.Nodup.sublist (List.Sublist.map _ (List.drop_sublist _ _)) ?_
        rw [List.map_append, List.nodup_append]
        refine ⟨g.once, keysFrom_nodup _ _ _, ?_⟩
        intro a ha b hb hab
        obtain ⟨x, hx, rfl⟩ := List.mem_map.mp ha
        obtain ⟨y, hy, rfl⟩ := List.mem_map.mp hb
        have h1 := g.before x hx
        have h2 := (keysFrom_mem hy).1
        omega
      · have h1 : (view vd).length ≤ 500 := by rw [hvd]; exact length_last _ _
        simpa [view] using h1
      · show nextKey a2 = _
        rw [ha2, Function.iterate_succ_apply']

/-! ## A key is taken once -/

/-- The key of the message `n` is gone: the chain is past it, and does not
keep it. -/
def Spent (c : RecvChain) (n : ℕ) : Prop :=
  n < c.iteration.val ∧ ∀ e ∈ view c.skipped, e.1 ≠ n

/-- A chain as it comes from its sender keeps no key. -/
theorem good_new (id iteration : U32) (key reader : Key) :
    Good ⟨id, iteration, key, reader, ⟨alloc.vec.Vec.new _⟩⟩ := by
  constructor <;> simp [view, alloc.vec.Vec.new]

/-- Once a message opened, its key is gone. -/
theorem spent_of_ok {c c' : RecvChain} {m : GroupMessage} {pt : alloc.vec.Vec U8}
    (g : Good c) (h : Moves c m (.Ok pt) c') : Spent c' m.iteration.val := by
  rcases h with ⟨h, _⟩ | ⟨_, h, _⟩ | ⟨_, _, h, _⟩ | ⟨hlt, k, _, _, hi, _, hq⟩ | ⟨_, h, _⟩ |
    ⟨h1, h2, _, hi, _, hq⟩
  · cases h
  · cases h
  · cases h
  · refine ⟨by rw [hi]; exact hlt, fun e he => ?_⟩
    rw [hq] at he
    simpa using (List.mem_filter.mp he).2
  · cases h
  · refine ⟨by omega, fun e he => ?_⟩
    rw [hq] at he
    rcases List.mem_append.mp (mem_of_mem_last he) with h3 | h3
    · have := g.before e h3; omega
    · have := (keysFrom_mem h3).2; omega

/-- And stays so, whatever comes. -/
theorem spent_stays {c c' : RecvChain} {m : GroupMessage}
    {r : core.result.Result (alloc.vec.Vec U8) CryptoError} {n : ℕ}
    (h : Moves c m r c') (s : Spent c n) : Spent c' n := by
  rcases h with ⟨_, rfl⟩ | ⟨_, _, rfl⟩ | ⟨_, _, _, rfl⟩ | ⟨_, k, _, _, hi, _, hq⟩ | ⟨_, _, rfl⟩ |
    ⟨h1, h2, _, hi, _, hq⟩
  · exact s
  · exact s
  · exact s
  · refine ⟨by rw [hi]; exact s.1, fun e he => ?_⟩
    rw [hq] at he
    exact s.2 e (List.mem_of_mem_filter he)
  · exact s
  · refine ⟨by have := s.1; omega, fun e he => ?_⟩
    rw [hq] at he
    rcases List.mem_append.mp (mem_of_mem_last he) with h3 | h3
    · exact s.2 e h3
    · have := (keysFrom_mem h3).1; have := s.1; omega

/-- A message whose key is gone is refused, and changes nothing. -/
theorem spent_refused (c : RecvChain) (me : Key) (t : Tagged) (g : Good c)
    (s : Spent c t.message.iteration.val) : ∃ e, step c me t = ok (.Err e, c) := by
  obtain ⟨r, c', hstep, _, h⟩ := step_spec c me t g
  rcases h with ⟨rfl, rfl⟩ | ⟨_, rfl, rfl⟩ | ⟨_, _, rfl, rfl⟩ | ⟨_, k, hk, _⟩ | ⟨h, _⟩ | ⟨h, _⟩
  · exact ⟨_, hstep⟩
  · exact ⟨_, hstep⟩
  · exact ⟨_, hstep⟩
  · exact absurd rfl (s.2 _ hk)
  · have := s.1; omega
  · have := s.1; omega

/-- A message that claims the last number that 32 bits hold opens nothing
and changes nothing, by `step` itself: the chain never has to count past that
number. -/
theorem last_refused (c : RecvChain) (me : Key) (t : Tagged) (g : Good c)
    (h : t.message.iteration.val = U32.max) : ∃ e, step c me t = ok (.Err e, c) := by
  have hmax : c.iteration.val ≤ U32.max := by scalar_tac
  obtain ⟨r, c', hstep, _, m⟩ := step_spec c me t g
  rcases m with ⟨rfl, rfl⟩ | ⟨_, rfl, rfl⟩ | ⟨_, _, rfl, rfl⟩ | ⟨h1, _⟩ | ⟨_, rfl, rfl⟩ |
    ⟨_, _, _, h1, _⟩
  · exact ⟨_, hstep⟩
  · exact ⟨_, hstep⟩
  · exact ⟨_, hstep⟩
  · omega
  · exact ⟨_, hstep⟩
  · have : c'.iteration.val ≤ U32.max := by scalar_tac
    omega

/-- What `GroupKeyStore::decrypt` does with the chain of a message, in the
three lines that are not translated: `step` works on a copy, which takes the
place of the chain only if the message opened. -/
def take (c : RecvChain) (me : Key) (t : Tagged) :
    Result (Option (alloc.vec.Vec U8) × RecvChain) := do
  let (r, c') ← step c me t
  match r with
  | .Ok pt => ok (some pt, c')
  | .Err _ => ok (none, c)

/-- The messages that come for a chain, one after the other: what each gives. -/
def run (c : RecvChain) (me : Key) : List Tagged → Result (List (Option (alloc.vec.Vec U8)) × RecvChain)
  | [] => ok ([], c)
  | t :: ts => do
    let (o, c) ← take c me t
    let (l, c) ← run c me ts
    ok (o :: l, c)

theorem take_spec (c : RecvChain) (me : Key) (t : Tagged) (g : Good c) :
    ∃ o c', take c me t = ok (o, c') ∧ Good c' ∧
      (∀ n, Spent c n → Spent c' n) ∧ (o.isSome → Spent c' t.message.iteration.val) := by
  obtain ⟨r, c', hstep, g', h⟩ := step_spec c me t g
  cases r with
  | Ok pt =>
    exact ⟨some pt, c', by simp [take, hstep], g', fun n s => spent_stays h s,
      fun _ => spent_of_ok g h⟩
  | Err e => exact ⟨none, c, by simp [take, hstep], g, fun n s => s, by simp⟩

theorem run_spec (ts : List Tagged) (c : RecvChain) (me : Key) (g : Good c) :
    ∃ l c', run c me ts = ok (l, c') ∧ Good c' ∧ ∀ n, Spent c n → Spent c' n := by
  induction ts generalizing c with
  | nil => exact ⟨[], c, rfl, g, fun n s => s⟩
  | cons t ts ih =>
    obtain ⟨o, c1, h1, g1, s1, _⟩ := take_spec c me t g
    obtain ⟨l, c2, h2, g2, s2⟩ := ih c1 g1
    exact ⟨o :: l, c2, by simp [run, h1, h2], g2, fun n s => s2 n (s1 n s)⟩

/-- Whatever messages come for a chain and in whatever order, none makes
`step` panic and no more than 500 keys are kept; and once a message opened,
no message with its number opens again, whatever came in between: each key
is used once at most. -/
theorem opened_once (c c1 : RecvChain) (me : Key) (t : Tagged) (pt : alloc.vec.Vec U8)
    (g : Good c) (h : take c me t = ok (some pt, c1)) (ts : List Tagged)
    (again : Tagged) (same : again.message.iteration = t.message.iteration) :
    ∃ l c2, run c1 me ts = ok (l, c2) ∧ Good c2 ∧ c2.skipped.elems.val.length ≤ 500 ∧
      take c2 me again = ok (none, c2) := by
  obtain ⟨o, c', h', g1, _, sp⟩ := take_spec c me t g
  rw [h, Result.ok.injEq, Prod.mk.injEq] at h'
  obtain ⟨rfl, rfl⟩ := h'
  obtain ⟨l, c2, hrun, g2, s2⟩ := run_spec ts c1 me g1
  have spent := s2 _ (sp rfl)
  obtain ⟨e, he⟩ := spent_refused c2 me again g2 (same ▸ spent)
  exact ⟨l, c2, hrun, g2, g2.few, by simp [take, he]⟩

/-! ## The key of a message -/

theorem keysFrom_key {k : Key} {first n : ℕ} {e : ℕ × Key} (h : e ∈ keysFrom k first n) :
    e.2 = msgKey (nextKey^[e.1 - first] k) := by
  induction n generalizing k first with
  | zero => simp [keysFrom] at h
  | succ n ih =>
    rcases List.mem_cons.mp h with rfl | h
    · simp
    · have h1 := (keysFrom_mem h).1
      rw [ih h, show e.1 - first = (e.1 - (first + 1)) + 1 by omega, Function.iterate_succ_apply]

/-- The chain comes from the key `k0` of the message `first`: its key and
those that it keeps are the ones that the sender has for these numbers. -/
structure From (k0 : Key) (first : ℕ) (c : RecvChain) : Prop where
  after : first ≤ c.iteration.val
  key : c.chain_key = nextKey^[c.iteration.val - first] k0
  kept : ∀ e ∈ view c.skipped, first ≤ e.1 ∧ e.2 = msgKey (nextKey^[e.1 - first] k0)

/-- The key that opens the message `n`, in a chain that started with `k0` at
`first`. -/
def keyOf (k0 : Key) (first n : ℕ) : Key := msgKey (nextKey^[n - first] k0)

/-- Whatever came before, a message is opened with the key of its number in
the chain and with no other, and the chain goes on as the sender's does. -/
theorem key_of_number {k0 : Key} {first : ℕ} {c c' : RecvChain} {m : GroupMessage}
    {r : core.result.Result (alloc.vec.Vec U8) CryptoError}
    (f : From k0 first c) (h : Moves c m r c') :
    From k0 first c' ∧ (c' ≠ c → Opens (keyOf k0 first m.iteration.val) m r) := by
  rcases h with ⟨_, rfl⟩ | ⟨_, _, rfl⟩ | ⟨_, _, _, rfl⟩ | ⟨_, k, hk, hop, hi, hck, hq⟩ |
    ⟨_, _, rfl⟩ | ⟨h1, h2, hop, hi, hck, hq⟩
  · exact ⟨f, fun h => absurd rfl h⟩
  · exact ⟨f, fun h => absurd rfl h⟩
  · exact ⟨f, fun h => absurd rfl h⟩
  · refine ⟨⟨by rw [hi]; exact f.after, by rw [hck, hi]; exact f.key, fun e he => ?_⟩, fun _ => ?_⟩
    · rw [hq] at he; exact f.kept e (List.mem_of_mem_filter he)
    · have := (f.kept _ hk).2
      simp only at this
      rw [keyOf, ← this]; exact hop
  · exact ⟨f, fun h => absurd rfl h⟩
  · have ha := f.after
    have hkey : ∀ j, nextKey^[j] c.chain_key = nextKey^[c.iteration.val - first + j] k0 := by
      intro j; rw [f.key, ← Function.iterate_add_apply, Nat.add_comm]
    refine ⟨⟨by omega, ?_, fun e he => ?_⟩, fun _ => ?_⟩
    · rw [hck, hkey, hi]; congr 1; omega
    · rw [hq] at he
      rcases List.mem_append.mp (mem_of_mem_last he) with h3 | h3
      · exact f.kept e h3
      · have h4 := keysFrom_mem h3
        refine ⟨by omega, ?_⟩
        rw [keysFrom_key h3, hkey]; congr 2; omega
    · rw [keyOf, show m.iteration.val - first
        = c.iteration.val - first + (m.iteration.val - c.iteration.val) by omega, ← hkey]
      exact hop

end clos_crypto.sender_key
