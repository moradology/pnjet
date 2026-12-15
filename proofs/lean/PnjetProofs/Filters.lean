import Lean

namespace PnjetProofs.Filters

def widen (x : BitVec 8) : BitVec 16 := BitVec.ofNat 16 x.toNat

theorem widen_nat (x : BitVec 8) : (widen x).toNat = x.toNat := by
  change x.toNat % 65536 = x.toNat
  have hx := x.isLt
  omega

theorem widen_int (x : BitVec 8) : (widen x).toInt = (x.toNat : Int) := by
  rw [BitVec.toInt_eq_toNat_bmod, widen_nat]
  have hx := x.isLt
  apply Int.bmod_eq_of_le <;> omega

/-! Paeth decoding, one widened byte lane at a time. -/

/-- RFC 2083 §6.6, with unbounded intermediate arithmetic. -/
def paethSpec (a b c : BitVec 8) : BitVec 8 :=
  let p := (a.toNat : Int) + b.toNat - c.toNat
  let pa := (p - a.toNat).natAbs
  let pb := (p - b.toNat).natAbs
  let pc := (p - c.toNat).natAbs
  if pa ≤ pb ∧ pa ≤ pc then a else if pb ≤ pc then b else c

/-- Each signed lane equals its mathematical difference, including the sum. -/
theorem paeth_bounds (a b c : BitVec 8) :
    let da := widen b - widen c
    let db := widen a - widen c
    let dc := da + db
    da.toInt = (b.toNat : Int) - c.toNat ∧
    db.toInt = (a.toNat : Int) - c.toNat ∧
    dc.toInt = da.toInt + db.toInt ∧
    (-255 ≤ da.toInt ∧ da.toInt ≤ 255) ∧
    (-255 ≤ db.toInt ∧ db.toInt ≤ 255) ∧
    (-510 ≤ dc.toInt ∧ dc.toInt ≤ 510) := by
  dsimp only
  have ha := a.isLt
  have hb := b.isLt
  have hc := c.isLt
  have diff (x : BitVec 8) :
      (widen x - widen c).toInt = (x.toNat : Int) - c.toNat := by
    rw [BitVec.toInt_sub, widen_int, widen_int]
    have hx := x.isLt
    apply Int.bmod_eq_of_le <;> omega
  rw [BitVec.toInt_add, diff b, diff a]
  have sum :
      ((b.toNat : Int) - c.toNat + ((a.toNat : Int) - c.toNat)).bmod (2^16) =
        (b.toNat : Int) - c.toNat + ((a.toNat : Int) - c.toNat) := by
    apply Int.bmod_eq_of_le <;> omega
  rw [sum]
  omega

/-- Signed maximum after machine negation, as in SSE2. -/
def absI16 (x : BitVec 16) : Int := max x.toInt (-x).toInt

theorem absI16_safe (x : BitVec 16) (lo : -510 ≤ x.toInt) (hi : x.toInt ≤ 510) :
    absI16 x = (x.toInt.natAbs : Int) := by
  have neg : (-x).toInt = -x.toInt := by
    rw [BitVec.toInt_neg]
    apply Int.bmod_eq_of_le <;> omega
  rw [absI16, neg]
  omega

/-- SSE2 uses disjoint masks. A true mask passes the entire lane. -/
def selectLane (a b c : BitVec 8) (pa pb pc : Int) : BitVec 8 :=
  let m := min (min pa pb) pc
  let maskA := pa = m
  let maskB := ¬maskA ∧ pb = m
  if maskA then a else if maskB then b else c

theorem selectLane_neon (a b c : BitVec 8) (pa pb pc : Int) :
    selectLane a b c pa pb pc =
      if pa = min (min pa pb) pc then a
      else if pb = min (min pa pb) pc then b else c := by
  dsimp only [selectLane]
  by_cases h : pa = min (min pa pb) pc
  · simp only [ite_eq_left h]
  · simp only [h, ite_false, not_false_eq_true, true_and]

theorem selectLane_spec (a b c : BitVec 8) (pa pb pc : Nat) :
    selectLane a b c pa pb pc =
      if pa ≤ pb ∧ pa ≤ pc then a else if pb ≤ pc then b else c := by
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

def paethSimd (a b c : BitVec 8) : BitVec 8 :=
  let da := widen b - widen c
  let db := widen a - widen c
  selectLane a b c (absI16 da) (absI16 db) (absI16 (da + db))

theorem paeth_equiv (a b c : BitVec 8) : paethSimd a b c = paethSpec a b c := by
  obtain ⟨da, db, dc, ra, rb, rc⟩ := paeth_bounds a b c
  dsimp only [paethSimd, paethSpec]
  have ea := absI16_safe (widen b - widen c) (by omega) (by omega)
  have eb := absI16_safe (widen a - widen c) (by omega) (by omega)
  rw [ea, eb,
      absI16_safe _ rc.1 rc.2, dc, da, db, selectLane_spec]
  rw [show (a.toNat : Int) + b.toNat - c.toNat - a.toNat = (b.toNat : Int) - c.toNat by omega,
      show (a.toNat : Int) + b.toNat - c.toNat - b.toNat = (a.toNat : Int) - c.toNat by omega,
      show (a.toNat : Int) + b.toNat - c.toNat - c.toNat =
        (b.toNat : Int) - c.toNat + ((a.toNat : Int) - c.toNat) by omega]

/-! Average decoding. The widened shift precedes the wrapping byte addition. -/

def avgLane (a b : BitVec 8) : BitVec 8 :=
  BitVec.ofNat 8 ((widen a + widen b) >>> 1).toNat

theorem avg_predictor (a b : BitVec 8) :
    (avgLane a b).toNat = (a.toNat + b.toNat) / 2 := by
  have ha := a.isLt
  have hb := b.isLt
  change ((widen a + widen b) >>> 1).toNat % 256 = _
  rw [BitVec.toNat_ushiftRight, BitVec.toNat_add, widen_nat, widen_nat,
      Nat.shiftRight_eq_div_pow]
  omega

theorem avg_reconstruct (a b cur : BitVec 8) :
    (cur + avgLane a b).toNat = (cur.toNat + (a.toNat + b.toNat) / 2) % 256 := by
  rw [BitVec.toNat_add, avg_predictor]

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
