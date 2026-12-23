# Windows 7 legacy build (T-017)

Sorter's main build targets Windows 10/11 (Rust 1.95+, Slint 1.19.1). Windows 7
SP1 x64 uses a separate, isolated legacy tree built by `scripts/build-win7.ps1`:

- toolchain: Rust **1.77.2** (`rustup toolchain install 1.77.2 --profile minimal`);
- UI: Slint **1.9.2** (MSRV 1.77);
- static CRT: `RUSTFLAGS=-C target-feature=+crt-static`;
- `sorter-core`: `directories = "=5.0.1"` instead of `6` so the dependency tree
  stays compatible with Cargo/rustc 1.77;
- `Cargo.lock`: this directory's `Cargo.lock`, used only by the legacy build.
  The main workspace lock is never modified.

`scripts/build-win7.ps1` copies tracked inputs to `target/win7-src/`, applies the
manifest patches, copies this lock, builds into `target/win7-target/`, then
packages `Sorter-<version>-win7-x64-portable.zip` and
`Sorter-<version>-win7-x64-setup.exe` in `dist/` (installer `MinVersion=6.1sp1`).

## Regenerating Cargo.lock

Modern Cargo can resolve versions compatible with `rust-version = "1.77"` using
the MSRV fallback resolver:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build-win7.ps1 -RegenerateLock -NoInstaller
```

The resolver still does not know about crates that omit `rust-version` but use
edition 2024 or newer APIs. The script then pins the known incompatible crates
(`clru 0.6.2`, `ab_glyph 0.2.32`, `linked_hash_set 0.1.5`, `fontdue 0.9.3`,
`immutable-chunkmap 2.0.6`); the same versions are in the checked-in lock.
Review the lock diff and verify with:

```powershell
cargo +1.77.2 build --release --locked -p sorter-app
```

Verification on a real Windows 7 SP1 machine or VM is still required; see
`docs/STATUS.md` for the current status.
