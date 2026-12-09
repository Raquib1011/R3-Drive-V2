# R3-Drive-V2

Share a folder from your PC to other PCs on the same local network. No internet, password-protected, stream or download files directly.

## Status

- **Step 1 (done):** folder listing, file serving with HTTP Range (seeking, resumable downloads), path-traversal protection.
- **Step 2 (done):** TLS with a self-signed certificate made on first run, SPAKE2 password login over Argon2id hashes, session tokens, wrong-password lockout, LAN binding, and a CLI client (`trust`, `shares`, `ls`, `get`).
- **Next:** desktop GUI (Tauri 2), LAN discovery and QR codes, then Android.

## Layout

```
crates/
  r3-core/   library: shares, safe paths, TLS, auth, HTTPS server and client (reused by the GUI and Android)
  r3-cli/    the `r3` command-line app
scripts/
  setup-toolchain.ps1   one-time Rust + MinGW setup on H: (nothing on C:)
  check.cmd             build + run all tests, log in target\r3-check.log
```

## Toolchain (Windows, nothing on C:)

Uses the GNU toolchain (`x86_64-pc-windows-gnu`) with a portable WinLibs MinGW, so Visual Studio is not needed. One-time setup:

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\setup-toolchain.ps1 -RemoveOldC
```

This puts rustup, cargo, MinGW and all build temp files under `H:\dev` (change with `-DevRoot`). Reopen VS Code afterwards.

## Use

```powershell
cargo test
cargo build --release          # the app is target\release\r3.exe
```

**On the PC with the files:**

```powershell
r3 serve --folder "D:\Movies" --name "Movies"
```

It asks you to choose a password, then prints the certificate fingerprint and the address to connect to. Tell the password to people in person.

**On another PC:**

```powershell
r3 trust 192.168.1.20              # shows the fingerprint; type y only if it matches the sharing PC's screen
r3 shares 192.168.1.20
r3 ls 192.168.1.20 Movies          # asks for the password
r3 ls 192.168.1.20 Movies "Series/Season 1"
r3 get 192.168.1.20 Movies "Series/Season 1/ep01.mkv"
```

`get` saves into `r3-downloads\` next to `r3.exe` unless you pass `--out`. Run the same `get` again to resume an interrupted download.

## API

All endpoints are HTTPS only.

| Method | Path | Auth | Purpose |
|---|---|---|---|
| GET | `/api/shares` | none | List shares (id + name only) |
| GET | `/api/shares/{id}/auth` | none | Argon2 salt + parameters for the share |
| POST | `/api/shares/{id}/auth/start` | none | SPAKE2 message exchange |
| POST | `/api/shares/{id}/auth/finish` | none | Key confirmation, returns a session token |
| POST | `/api/shares/{id}/auth/logout` | token | End the session |
| GET | `/api/shares/{id}/list?path=sub/dir` | token | List a folder inside a share |
| GET | `/api/shares/{id}/file/{path}` | token | Stream/download a file (supports `Range`) |

Send the token as `Authorization: Bearer <token>`, or `?token=<token>` for media players that can't set headers.

## Security design

- **Portable:** everything the app writes goes next to the executable (`r3-data\` for the certificate, key and trusted servers, `r3-downloads\` for downloads). It never uses AppData, temp folders or the C: drive.
- **Passwords are never sent automatically.** The sharer tells people in person. QR codes and discovery carry only the address and certificate fingerprint.
- **The password never crosses the network, not even hashed.** The server keeps only `Argon2id(password, salt)`. Client and server prove they know it with SPAKE2, so an eavesdropper or a fake server can't test guesses offline.
- **Certificate pinning.** Clients trust a server only by its certificate fingerprint, checked by eye once with `r3 trust`. The login is also bound to that fingerprint, so a man-in-the-middle fails even if the check was skipped.
- **Sessions** are random 256-bit tokens, valid for 12 hours, only for the share and the device that logged in.
- **Wrong passwords:** after 5 failed attempts that device is locked out for 5 minutes; each later lockout lasts 10 minutes. Never permanent: a correct password, or an hour without failures, clears the record.
