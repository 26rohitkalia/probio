# Probio Bundled SPICE Runtime Directory

Run `./scripts/bundle_spice_runtime.sh` prior to `cargo tauri build` to stage
`libngspice` and trusted XSPICE codemodels (`digital.cm`, `analog.cm`,
`spice2poly.cm`, `table.cm`, `xtradev.cm`, `xtraevt.cm`) along with a strictly
verified `manifest.sha256.json` checksum file into this resource directory.

At runtime, `probio-sim` verifies every bundled artifact's SHA-256 digest before
loading it, and gracefully falls back to KiCad or system `libngspice` installs
when running in development mode or if a bundle is absent.
