# Asset policy (rule #1)

**Nothing from the game goes into this repository.** Zip builds everything
on the user's machine from files the user supplies. The same holds for the
other titles used for testing and for any other proprietary material.

`xtask/src/policy.rs`, `crates/zip-core/src/policy.rs` and `.gitignore`
point here.

## What may not be committed

In no form (files, string literals, test fixtures, snapshots, documents):

- the title's assets: models, textures, shaders, audio, video, text,
  archives;
- its executable or DLLs, or any part of them: code, data sections,
  strings, tables, resources;
- anything made from those: converted assets, translated or dumped
  shaders, disassembly, extracted tables, screenshots, minidumps, logs
  that quote the title's output.

## What may

- Our own code that reads and writes the formats.
- Identities of a build: a BLAKE3 hash of an executable, a CodeView GUID
  and age.
- Per-build offsets of the functions we hook or patch, under names of our
  own, and short byte patterns that find them.
- Small constants needed to interoperate (magic numbers, enum values,
  struct layouts), written by us.
- Test data that our own code generates.

## Exceptions

Each one is listed by exact path, with its reason, in `EXCEPTIONS` in
`xtask/src/policy.rs`. No other file of this kind is accepted.

- `crates/zip-formats/src/bcpack-tables.bin` (about 78 KB): the BCPack
  format's constant tables (entropy models, rank tables, control codes,
  per-format dictionaries). No BCPack stream decodes without exactly these,
  and they cannot be derived. They are part of the format, not our work,
  and the repository's licence does not cover them. Owner's decision,
  2026-11-23.
- `fidelityfx/amd_fidelityfx_upscaler_dx12.dll` and
  `fidelityfx/amd_fidelityfx_framegeneration_dx12.dll`: AMD's signed PC
  FSR upscaler and frame generation from the FidelityFX SDK v2.4.0, which
  AMD's licence lets us redistribute in binary form
  (`third_party/AMD-FidelityFX-SDK-LICENSE.md`). They are not from the
  game. `cargo xtask fidelityfx` fetches them again and checks them
  against AMD's git blob hashes (`fidelityfx/README.md`). Owner's
  decision, 2026-12-01.

## Where the user's data lives

Configured in `zip.toml` (copy `zip.example.toml`), or by the environment
variables that override it:

| What | Setting | Default |
|---|---|---|
| The user's dump of the title | `game_dir`, `ZIP_GAME_DIR` | none: must be set, outside the repository |
| Other titles for platform tests | `test_titles`, `ZIP_TEST_TITLES` | none |
| Derived data: translated shaders, pipelines, prepared images, the driver's cache | `cache_dir`, `ZIP_CACHE_DIR` | the checkout's `cache` folder; outside a checkout `%LOCALAPPDATA%\zip\cache` |
| What the title saves, its temporary files, our minidumps (`<title id>\dumps`) | `data_dir`, `ZIP_DATA_DIR` | `%LOCALAPPDATA%\zip\data` |

The checkout's `cache` folder is the one place inside a source tree where
game-derived data may be written (owner's decision, 2026-12-01). It is
git-ignored, and `cargo xtask policy` would refuse its files anyway.

Run logs and crash reports go to the checkout's `logs` folder when there
is one. It is git-ignored too. Crash reports quote the title's last
output, so share them with care. Minidumps hold the title's memory and are
kept out of `logs` on purpose.

## How it is enforced

1. `.gitignore` keeps the common data types, `cache/` and `logs/` out of
   `git status`.
2. `cargo xtask policy` checks every tracked file (`--staged`: what is
   about to be committed) against an allowlist:
   - the file type or name is on the list;
   - it is under 640 KiB, measured as the working copy has it (with
     `core.autocrlf` on Windows, CRLF line endings count);
   - it holds no binary data and none of the forbidden signatures
     (executables, shader containers, textures, archives and the like);
   - it holds no hex or base64 run longer than 512 characters.

   `cargo test` runs the same check (`repository_passes_policy` in xtask).
   `cargo xtask install-hooks` points git at `.githooks` for a pre-commit
   run, but that folder is not in the tree yet.
3. At run time, whatever writes derived data calls
   `zip_core::ensure_outside_repo` on the destination first: it refuses
   any path inside a source tree except its `cache` folder.
4. Tests that need the real files take their paths from the environment
   (`ZIP_GAME_DIR`, `ZIP_TEST_TITLES`) and skip when they are not set. They
   check properties, never stored copies of what they read.

## If something slips through

A commit that deletes the file is not enough: it stays in the history.
Rewrite the history (`git filter-repo --path <file> --invert-paths`),
force-push, and have everyone clone again.
