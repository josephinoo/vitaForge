# NEON off for 32-bit ARM only

Vendored simd-adler32 0.3.10 (crates.io). Upstream MIT license kept in LICENSE.md.

Upstream compiles its NEON path on 32-bit `arm` when the `nightly` feature is on,
through `core::arch::arm` intrinsics that are unstable for this toolchain. That
used to force `-C target-feature=-neon` on the whole app, which also took NEON
away from every other crate.

Changes: `src/imp/neon.rs` gates the NEON path on `target_arch = "aarch64"` only,
and `src/lib.rs` drops the `stdarch_arm_neon_intrinsics` feature gate. On the Vita
Adler-32 uses the scalar path, as before. Dev-dependencies are removed from
Cargo.toml so the vendored copy needs nothing else.

Drop the patch once upstream builds on armv7 with `+neon`.
