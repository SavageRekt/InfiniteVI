# Engineering Rules (AGENTS.md)
- Target hardware: Intel x86-64 CPU + NVIDIA RTX 4090 (Wave32 native) on Windows 11 (native D3D12) and Linux (Wine/VKD3D-Proton).
- Work on ONE task per prompt. Never refactor unrelated crates or files.
- Before editing, quote the exact file, function, and line causing the issue.
- Never cheat to improve metrics: do not skip draw calls, lower internal resolution, disable passes, or silence validation logs.
- Run `cargo check --workspace` after every edit. If it fails after 2 attempts, run `git checkout -- .` and stop.
