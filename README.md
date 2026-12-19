# InfiniteVI

A custom Windows/Linux fork and launcher (**Infinite**) built to stop fighting shaders, hitches, and broken configs and just play the game.

It does not give a fuck, it just runs.

## Quick Start
- Grab the latest `InfiniteVI-win64-*.zip` from **Releases**.
- Extract it and run `infinite-launcher.exe`.
- Point it at your files/save, flip on **Ray Reconstruction** if you don't want spray-paint cars, and play.

## What's Inside
- **One window (`Infinite`):** Profile X/S switching, save manager, Ray Reconstruction (`LARP_RR`), diagnostics (`LARP_DIAG`), and live `infinite-ipc` telemetry (FPS, VRAM, RT/BLAS/SER, Stop/Restart).
- **Drop-in layout:** `infinite.exe` and `shader-replace/` resolve straight next to the launcher.
- **No bloat in releases:** No proprietary NVIDIA/Microsoft DLLs or junk logs bundled.

## Credits (No-BS)
Built on top of the hard work of the upstream ecosystem—full respect to everyone who got us here:
- **[LarpCity (`larp`)](https://github.com/larpcity/larp)** & the original runner authors for the core D3D12 translation work.
- **[VODKA](https://github.com/skuza-oss/vodka)**, **[CNF](https://github.com/Oryx89/cnf)**, **[VIctory](https://github.com/Marvisak/VIctory)**, and **[XCL](https://github.com/ivall/xcl)** for runtime research and tooling.
- **[egui / eframe](https://github.com/emilk/egui)** and the Rust/open-source community keeping everything fast and clean.

## License
GPL-3.0-or-later — see `launcher/LICENSE` and `runner/LICENSE`.
