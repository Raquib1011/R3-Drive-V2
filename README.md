# R3-Drive-V2

Share a folder from your PC to other PCs on the same local network. No internet, password-protected, stream or download files directly.

## Status

**Step 1: core server (localhost only).** Folder listing and file serving with HTTP Range support (seeking and resumable downloads), plus path-traversal protection. Binding to the network is disabled until password authentication lands in step 2.

## Layout

```
crates/
  r3-core/   library: shares, safe path resolution, HTTP server (reused later by the GUI and Android)
  r3-cli/    development CLI for running a share from the terminal
```

## Toolchain (Windows, nothing on C:)

Uses the GNU toolchain (`x86_64-pc-windows-gnu`) with a portable WinLibs MinGW, so Visual Studio is not needed. One-time setup:

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\setup-toolchain.ps1 -RemoveOldC
```

This puts rustup, cargo, MinGW and all build temp files under `H:\dev` (change with `-DevRoot`). Reopen VS Code afterwards.

## Run

```powershell
cargo test
cargo run -p r3-cli -- --folder "D:\Movies" --name "Movies"
```

Then open http://127.0.0.1:7878/api/shares in a browser.

## API (step 1)

| Method | Path | Purpose |
|---|---|---|
| GET | `/api/shares` | List shares (id + name only, never the real folder path) |
| GET | `/api/shares/{id}/list?path=sub/dir` | List a folder inside a share |
| GET | `/api/shares/{id}/file/{path}` | Stream/download a file (supports `Range`) |

## Design rules

- **Portable:** everything the app writes goes into `r3-data/` next to the executable. It never uses AppData, temp folders or the C: drive.
- **Passwords are never sent automatically.** The sharer tells people the password in person. QR codes and discovery carry only the address and certificate fingerprint.
- **Wrong passwords:** after 5 failed attempts, that device is locked out for a while (5 minutes, rising to 10 for repeat offenders). Never permanently.
