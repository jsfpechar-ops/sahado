# Windows build (x86_64-pc-windows-msvc) via cargo-xwin

Reproducible cross-compilation of the POS binary from macOS to Windows.
Verified on macOS (arm64) with Rust 1.100.1, cargo-xwin 0.25.0.

The project is intentionally pure-Rust (rustls, bundled SQLite, no native
OpenSSL), so **no Cargo.toml changes were needed** for the MSVC target.
The only host-side requirement beyond the commands below is an `llvm-ar`
on `PATH` (needed by `ring`'s build script via cc-rs) — provided by the
rustup `llvm-tools` component.

## Prerequisites (one-time, on the build machine)

```bash
source ~/.cargo/env
rustup target add x86_64-pc-windows-msvc
rustup component add llvm-tools   # provides llvm-ar
cargo install cargo-xwin --locked   # slow: ~10-20 min on first install
```

`llvm-ar` lives in the rustlib bin dir; put it on `PATH` for the build:

```bash
export PATH="$HOME/.rustup/toolchains/stable-$(uname -m)-apple-darwin/lib/rustlib/$(uname -m)-apple-darwin/bin:$PATH"
```

(cargo-xwin itself downloads and splats the MSVC CRT + Windows SDK into
`~/Library/Caches/cargo-xwin/` on first use, and supplies `lld-link` and
`clang-cl` automatically — no Visual Studio install needed.)

## Build

```bash
cd /Users/josefp/Documents/sahado   # project root
source ~/.cargo/env
cargo xwin build --release --target x86_64-pc-windows-msvc
```

First run also downloads/splats the Windows SDK (~1 GB) and compiles all
dependencies; expect 15-30 min total. Rebuilds are incremental and fast.

## Artifact

The binary lands at:

```
target/x86_64-pc-windows-msvc/release/pos.exe
```

Verified output: `PE32+ executable (console) x86-64, for MS Windows`,
8,022,528 bytes (~7.7 MiB) with the current release profile
(`opt-level = 2`, `lto = true`, `codegen-units = 1`).

## Deploy to the shop laptop (C:\POS_Test\)

Copy the exe together with the runtime files it expects next to it:

```
target/x86_64-pc-windows-msvc/release/pos.exe   ->  C:\POS_Test\pos.exe
config.toml                                      ->  C:\POS_Test\config.toml
docs\eet2\  (CA certs, e.g. ca_eet-root_prod.pem,
             ca_eet-sub_prod.pem, *.p12)        ->  C:\POS_Test\docs\eet2\
certs\  (shop EET .p12 referenced by config.toml) ->  C:\POS_Test\certs\
```

Runtime user settings (mail / cloud / shop identity / mode, entered via `/admin`)
are persisted to `settings_overrides.json` next to the exe — no need to ship it;
it is created on first save. Do NOT hand-edit `config.toml` on the shop PC.

Example (from the build machine, adjust user/host):

```powershell
# on the Windows laptop, or via scp from macOS:
scp target/x86_64-pc-windows-msvc/release/pos.exe shop-laptop:C:/POS_Test/pos.exe
scp config.toml                                     shop-laptop:C:/POS_Test/config.toml
scp -r docs/eet2                                     shop-laptop:C:/POS_Test/docs/eet2
```

Then on the laptop:

```powershell
cd C:\POS_Test
.\pos.exe
```

The app reads `config.toml` from the working directory, stores its SQLite
database under the configured `data_dir`, and loads EET CA certs from
`docs/eet2/` (and the shop `.p12` from `cert_path` in `config.toml`).

## Notes / troubleshooting

- If the build fails with `failed to find tool "llvm-ar"` (from the `ring`
  crate's build script), run `rustup component add llvm-tools` and add the
  rustlib bin dir to `PATH` as shown above.
- `cargo test` on the host is unaffected by the Windows target; the xwin
  build does not modify `Cargo.toml`, `src/`, `config.toml`, or `docs/`.
