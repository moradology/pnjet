# PNG filter proofs

With [elan](https://github.com/leanprover/elan) installed, run from this directory:

```sh
lake build
lake env lean check_axioms.lean
```

The project uses Lean 4.36.0 with no external packages. The audit checks every
declaration in `PnjetProofs.Filters` and permits only `propext`,
`Classical.choice` and `Quot.sound` as axiom dependencies.

[Filters.lean](PnjetProofs/Filters.lean) models these operations by hand:

- **Paeth** in [the decoder](../../src/decode/mod.rs). For all byte triples,
  the signed differences and their negations fit in 16 bits. SSE2 mask
  selection and NEON nested selection respect RFC 2083's tie order.
- **Average** in the SSE2 decoder. Shifting the widened sum rounds down.
  Taking the low byte after addition gives the result modulo 256.
- **Sub** in [the encoder](../../src/encode/mod.rs). For 1–4 bytes per pixel,
  the AVX2, NEON and WebAssembly shuffle pattern selects the left byte in
  each full 16-byte block, including across blocks and at the row start.

Lean does not extract these models from Rust or verify intrinsic implementations,
loop execution, scalar tails, memory safety or the complete codec.
