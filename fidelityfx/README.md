# AMD FidelityFX upscaler (PC)

`amd_fidelityfx_upscaler_dx12.dll` is AMD's signed PC build of the FSR
upscaler (FSR 4.1.2, 3.1.6 and 2.3.4). With `ZIP_FSR_4K` (the launcher's
"4K" FSR options) or `ZIP_FSR_PC=1` (its "1080p" option: 1280x720 to
1920x1080), Zip runs the title's upscaler on it, on the host GPU.
`zip` and `zip-launcher` use this folder unless `ZIP_FIDELITYFX_DIR` or
`[paths].fidelityfx_dir` in `zip.toml` names another.

- Source: AMD's FSR SDK repository, `GPUOpen-LibrariesAndSDKs/FidelityFX-SDK`,
  tag `v2.4.0`, file `Kits/FidelityFX/signedbin/amd_fidelityfx_upscaler_dx12.dll`.
- Signed by Advanced Micro Devices (Authenticode); 57,664,272 bytes; git blob
  `6d01d9f52c412fc336350f04e948eb1bee196a38`.
- Fetched and checked by `cargo xtask fidelityfx`, which `cargo xtask build`
  also runs when the file is missing or another build.

It is the one executable the repository keeps, by the owner's decision
(2026-12-01): see the exception in `xtask/src/policy.rs`.

## License

Copyright (C) Advanced Micro Devices, Inc. All rights reserved.
Redistributed in binary form under AMD's license, reproduced in full in
[`third_party/AMD-FidelityFX-SDK-LICENSE.md`](../third_party/AMD-FidelityFX-SDK-LICENSE.md),
with its disclaimers. Reverse engineering, decompilation or disassembly of
this file is not permitted.
