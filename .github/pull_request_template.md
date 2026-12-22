## Summary
- Describe what this PR changes and why.

## Architectural Checklist
- [ ] Follows crate boundaries (`probio-core` / `probio-kicad` / `probio-sim` / `probio-app-core`)
- [ ] Uses `f64` for all electrical values, expressions, and measurements
- [ ] Routes state mutations through `probio_app_core::Command` (DRY, Undo-safe)
- [ ] Introduces zero idle polling/animation timers
- [ ] `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` pass
