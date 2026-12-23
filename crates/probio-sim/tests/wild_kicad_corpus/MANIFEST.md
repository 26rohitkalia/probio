# Unmodified Wild KiCad 8/9/10 Torture Suite Corpus

Every `.kicad_sch` file in this directory is stored **100% unmodified** from its upstream open-source repository.
Any parser, netlister, CST diff, pin-matching, value-parsing, or `libngspice` failure discovered by `wild_kicad_torture_suite.rs` is fixed strictly in Probio's Rust engine — never by editing these schematics.

| # | Project | Upstream Repo URL | Pinned Commit SHA | License | KiCad Format | Torture Features Exercised |
|---|---------|-------------------|-------------------|---------|--------------|----------------------------|
| 1 | `01_kicad_sallen_key` | https://github.com/KiCad/kicad-source-mirror | `3d84f2c41d58f0342bbc45ad188d1612282b6442` | CC-BY-SA-4.0 / GPL-3.0 | `20250114` (KiCad 9) | Active op-amp filter, SPICE properties, rotated passives, AC/TRAN live `libngspice` |
| 2 | `02_kicad_rectifier` | https://github.com/KiCad/kicad-source-mirror | `3d84f2c41d58f0342bbc45ad188d1612282b6442` | CC-BY-SA-4.0 / GPL-3.0 | `20250114` (KiCad 9) | Nonlinear diode rectifier, power sources, transient `libngspice` convergence |
| 3 | `03_kicad_complex_hierarchy` | https://github.com/KiCad/kicad-source-mirror | `3d84f2c41d58f0342bbc45ad188d1612282b6442` | CC-BY-SA-4.0 / GPL-3.0 | `20250114` (KiCad 9) | Multi-sheet reused sub-sheet (`ampli_ht.kicad_sch`), multi-unit op-amps, hierarchical pins, custom power rails, rotated/mirrored parts |
| 4 | `04_kicad_multichannel_mixer` | https://github.com/KiCad/kicad-source-mirror | `3d84f2c41d58f0342bbc45ad188d1612282b6442` | CC-BY-SA-4.0 / GPL-3.0 | `20250114` (KiCad 9) | Multi-channel hierarchical audio mixer (`channel_strip.kicad_sch`), buses, multi-unit ICs, DNP flags, rotated/mirrored symbols |
| 5 | `05_kicad_stickhub` | https://github.com/KiCad/kicad-source-mirror | `3d84f2c41d58f0342bbc45ad188d1612282b6442` | CC-BY-SA-4.0 / GPL-3.0 | `20250901` (KiCad 10) | KiCad 10 format, real USB Hub PCB, custom symbols, DNP flags, multi-rail power symbols |
| 6 | `06_olimex_esp32_poe` | https://github.com/OLIMEX/ESP32-POE | `a48aefca610ede3c000a1c92d3aa2effb6c1650e` | Apache-2.0 | `20230121` (KiCad 7/8) | Commercial production 656 KB PoE + Ethernet + ESP32 + DC-DC buck schematic; wild value formats (`2.2uF/6.3V/0603`, `4.99k/1%`, `NA(0R)`), custom power symbols, DNP, rotated/mirrored parts |
