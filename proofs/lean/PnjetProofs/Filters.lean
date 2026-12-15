import Lean

namespace PnjetProofs.Filters

/-! Paeth decoding, one widened byte lane at a time. -/

/-- RFC 2083 §6.6. Subtract in the integers, even when a + b < c. -/
def paethSpec (a b c : Nat) : Nat :=
  let p := (a : Int) + b - c
  let pa := (p - a).natAbs
  let pb := (p - b).natAbs
  let pc := (p - c).natAbs
  if pa ≤ pb ∧ pa ≤ pc then a else if pb ≤ pc then b else c

def absI16 (x : Int) : Int := max x (-x)

/-- SSE2 uses disjoint masks. A true mask passes the entire lane. -/
def selectLane (a b c pa pb pc : Int) : Int :=
  let m := min (min pa pb) pc
  let maskA := pa = m
  let maskB := ¬maskA ∧ pb = m
  if maskA then a else if maskB then b else c

def paethSimd (a b c : Int) : Int :=
  let da := b - c
  let db := a - c
  let dc := da + db
  selectLane a b c (absI16 da) (absI16 db) (absI16 dc)

theorem paeth_bounds (a b c : Nat) (ha : a ≤ 255) (hb : b ≤ 255) (hc : c ≤ 255) :
    let da := (b : Int) - c
    let db := (a : Int) - c
    let dc := da + db
    (-255 ≤ da ∧ da ≤ 255) ∧ (-255 ≤ db ∧ db ≤ 255) ∧
    (-510 ≤ dc ∧ dc ≤ 510) := by
  dsimp only
  omega

/-- The symmetric range excludes -32768, so negation and NEON vabs are safe. -/
theorem absI16_safe (x : Int) (lo : -510 ≤ x) (hi : x ≤ 510) :
    (-32767 ≤ x ∧ x ≤ 32767) ∧ (-32767 ≤ -x ∧ -x ≤ 32767) ∧
    absI16 x ≤ 32767 := by
  unfold absI16
  omega

theorem absI16_eq (x : Int) : absI16 x = (x.natAbs : Int) := by
  unfold absI16
  omega

/-- NEON nests two vbsl operations. The outer mask gives the first byte priority. -/
theorem selectLane_neon (a b c pa pb pc : Int) :
    selectLane a b c pa pb pc =
      if pa = min (min pa pb) pc then a
      else if pb = min (min pa pb) pc then b else c := by
  dsimp only [selectLane]
  by_cases h : pa = min (min pa pb) pc
  · simp only [ite_eq_left h]
  · simp only [h, ite_false, not_false_eq_true, true_and]

/-- Separate the tie rule from the arithmetic that produces the distances. -/
theorem selectLane_spec (a b c pa pb pc : Nat) :
    selectLane a b c pa pb pc =
      ((if pa ≤ pb ∧ pa ≤ pc then a else if pb ≤ pc then b else c : Nat) : Int) := by
  rw [selectLane_neon]
  by_cases ha : pa ≤ pb ∧ pa ≤ pc
  · have firstWins : (pa : Int) = min (min (pa : Int) pb) pc := by omega
    rw [ite_eq_left firstWins, ite_eq_left ha]
  · have firstLoses : (pa : Int) ≠ min (min (pa : Int) pb) pc := by omega
    rw [ite_eq_right firstLoses, ite_eq_right ha]
    by_cases hb : pb ≤ pc
    · have secondWins : (pb : Int) = min (min (pa : Int) pb) pc := by omega
      rw [ite_eq_left secondWins, ite_eq_left hb]
    · have secondLoses : (pb : Int) ≠ min (min (pa : Int) pb) pc := by omega
      rw [ite_eq_right secondLoses, ite_eq_right hb]

theorem paeth_equiv (a b c : Nat) (_ha : a ≤ 255) (_hb : b ≤ 255) (_hc : c ≤ 255) :
    paethSimd a b c = (paethSpec a b c : Int) := by
  dsimp only [paethSimd, paethSpec]
  rw [absI16_eq, absI16_eq, absI16_eq, selectLane_spec]
  rw [show (a : Int) + b - c - a = (b : Int) - c by omega,
      show (a : Int) + b - c - b = (a : Int) - c by omega,
      show (a : Int) + b - c - c = ((b : Int) - c) + ((a : Int) - c) by omega]

/-! Average decoding. The predictor is widened, but _mm_add_epi8 wraps each byte. -/

theorem avg_predictor (a b : Nat) (ha : a ≤ 255) (hb : b ≤ 255) :
    a + b ≤ 510 ∧ ((a + b) >>> 1) = (a + b) / 2 ∧ (a + b) / 2 ≤ 255 := by
  exact ⟨by omega, Nat.shiftRight_eq_div_pow (a + b) 1, by omega⟩

theorem avg_reconstruct (a b cur : Nat) (ha : a ≤ 255) (hb : b ≤ 255) (hc : cur ≤ 255) :
    cur + (a + b) / 2 ≤ 510 ∧
    ((cur + (a + b) / 2) &&& 0xFF) = (cur + (a + b) / 2) % 256 := by
  exact ⟨by omega, Nat.and_two_pow_sub_one_eq_mod (cur + (a + b) / 2) 8⟩

/-! Sub encoding. AVX2 alignr(cur, prev), NEON vext(prev, cur), and the WASM
shuffle all read 16 consecutive bytes from prev followed by cur. -/

def alignr (cur prev : Fin 16 → UInt8) (shift k : Fin 16) : UInt8 :=
  if h : shift.val + k.val < 16 then prev ⟨shift.val + k.val, h⟩
  else cur ⟨shift.val + k.val - 16, by omega⟩

theorem sub_lane (len i bpp : Nat) (src : Fin len → UInt8)
    (hbpp : 1 ≤ bpp ∧ bpp ≤ 4) (aligned : i % 16 = 0) (full : i + 16 ≤ len)
    (k : Fin 16) :
    let cur := fun j : Fin 16 => src ⟨i + j.val, by omega⟩
    let prev := fun j : Fin 16 =>
      if i = 0 then (0 : UInt8) else src ⟨i - 16 + j.val, by omega⟩
    alignr cur prev ⟨16 - bpp, by omega⟩ k =
      if i + k.val < bpp then 0 else src ⟨i + k.val - bpp, by omega⟩ := by
  dsimp only [alignr]
  have tile : i = 0 ∨ 16 ≤ i := by omega
  split <;> split <;> try split
  all_goals first | rfl | omega | (apply congrArg src; apply Fin.ext; try dsimp only)
  all_goals omega

end PnjetProofs.Filters
