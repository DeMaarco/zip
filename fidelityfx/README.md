# AMD FidelityFX (PC)

AMD's signed PC builds, run on the host GPU. `zip` and `zip-launcher` use
this folder unless `ZIP_FIDELITYFX_DIR` or `[paths].fidelityfx_dir` in
`zip.toml` names another.

- `amd_fidelityfx_upscaler_dx12.dll`: the FSR upscaler (FSR 4.1.2, 3.1.6 and
  2.3.4). With `ZIP_FSR_4K` (the launcher's "4K" FSR options) or
  `ZIP_FSR_PC=1` (its "1080p" option: 1280x720 to 1920x1080), Zip runs the
  title's upscaler on it. 57,664,272 bytes; git blob
  `6d01d9f52c412fc336350f04e948eb1bee196a38`.
- `amd_fidelityfx_framegeneration_dx12.dll`: FSR frame generation (FSR 3 and
  4.0.2). With `ZIP_FIDELITYFX_FRAMEGEN` (the launcher's "Frame Generation"
  option), Zip inserts generated frames between the upscaled ones; it needs
  the upscaler above in use. 29,679,376 bytes; git blob
  `445674331676665f18b5acd1b3c8621629cb0e75`.

Both come from AMD's FSR SDK repository,
`GPUOpen-LibrariesAndSDKs/FidelityFX-SDK`, tag `v2.4.0`, folder
`Kits/FidelityFX/signedbin/`, and are signed by Advanced Micro Devices
(Authenticode). `cargo xtask fidelityfx` fetches and checks them, and
`cargo xtask build` runs it when one is missing or another build.

They are the only executables the repository keeps, by the owner's
decision (2026-12-01): see the exceptions in `xtask/src/policy.rs`.

## License

Copyright (C) Advanced Micro Devices, Inc. All rights reserved.
Redistributed in binary form under AMD's license, reproduced in full in
[`third_party/AMD-FidelityFX-SDK-LICENSE.md`](../third_party/AMD-FidelityFX-SDK-LICENSE.md),
with its disclaimers. Reverse engineering, decompilation or disassembly of
these files is not permitted.
