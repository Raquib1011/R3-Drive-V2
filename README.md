# R3-Drive-V2

Share a folder from your PC to other PCs on the same local network. No internet, password-protected, stream or download files directly.

## Status

- **Step 1 (done):** folder listing, file serving with HTTP Range (seeking, resumable downloads), path-traversal protection.
- **Step 2 (done):** TLS with a self-signed certificate made on first run, SPAKE2 password login over Argon2id hashes, session tokens, wrong-password lockout, LAN binding, and a CLI client (`trust`, `shares`, `ls`, `get`).
- **Step 3 (done):** desktop app (Tauri 2) with LAN discovery, QR code, file browser, resumable downloads and in-app streaming, plus a portable release folder.
- **Next:** Android (Tauri 2 mobile).

## Layout

```
crates/
  r3-core/   library: shares, safe paths, TLS, auth, HTTPS server and client (reused by the GUI and Android)
  r3-cli/    the `r3` command-line app
  r3-desktop/  the R3-Drive desktop app (Tauri 2 window + Rust commands)
  r3-ui/       the interface, written in Rust (Leptos) and compiled to WebAssembly; styling in style.css
scripts/
  setup-toolchain.ps1   one-time setup on H: (nothing on C:): Rust, MinGW and the UI build tools
  setup-ui-tools.cmd    only the UI build tools (if the Rust toolchain is already set up)
  check.cmd             run all tests, log in logs\check.log
  build-desktop.cmd     build the desktop app (debug) and start it
  package.cmd           release build into dist\R3-Drive\ (portable folder)
```

## Toolchain (Windows, nothing on C:)

Uses the GNU toolchain (`x86_64-pc-windows-gnu`) with a portable WinLibs MinGW, so Visual Studio is not needed. One-time setup:

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\setup-toolchain.ps1 -RemoveOldC
```

This puts rustup, cargo, MinGW, build output (`H:\dev\target`) and all build temp files under `H:\dev` (change with `-DevRoot`). Reopen VS Code afterwards. Build output lives outside the project because MinGW's `windres` (used for the app icon) can't handle spaces in paths.

## Desktop app

Double-click `scripts\build-desktop.cmd`. It builds the Rust UI with `trunk build --release` (in `crates\r3-ui`), then the app, and starts it. The window is frosted glass with its own title bar: blur-behind on Windows 10, Mica on Windows 11 (both drag smoothly). No JavaScript is written by hand: the UI is Rust, and the only JS is the small loader Trunk generates and Tauri's own bridge.

- **Share tab:** add folders, give each a name and password, press *Start sharing*. It shows this PC's address, the certificate fingerprint and a QR code (address + fingerprint only).
- **Connect tab:** nearby servers appear automatically (or type an address). The first time, compare the fingerprint with the sharing PC's screen, then trust it. Pick a share, enter its password, browse, download (resumable) or press *Play* to stream video/audio in the app.

Streaming goes through a small proxy on `127.0.0.1` with a random secret in the URL, so the in-app player (or VLC via *Copy stream link*) can seek while the real connection stays pinned and authenticated. WebView2's profile is kept in `r3-data\webview\`, not AppData.

For a portable copy, run `scripts\package.cmd`. It also makes `dist\R3-Drive.zip`, ready to send: it contains only the app files, never `r3-data` or `r3-downloads`. The build: it builds release versions of `R3-Drive.exe` and `r3.exe` into `dist\R3-Drive\`, together with `WebView2Loader.dll`, which the app needs beside it. Copy that folder anywhere (a USB stick works). On a PC that will share folders, double-click `Allow-LAN-Access.cmd` once: it opens only R3-Drive's ports (7878, 7879), only to devices on your local network, only on Private networks. Internet and other apps are unaffected; `Remove-LAN-Access.cmd` undoes it. It needs Microsoft's WebView2 runtime, which Windows 10/11 already include.

## Command line

```powershell
cargo test
cargo build --release          # outputs go to H:\dev\target\release\
```

**On the PC with the files:**

```powershell
r3 serve --folder "D:\Movies" --name "Movies"
```

It asks you to choose a password, then prints the certificate fingerprint and the address to connect to. Tell the password to people in person.

**On another PC:**

```powershell
r3 find                            # lists R3-Drive servers on the network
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

- **Discovery** (UDP port 7879) only announces port, fingerprint and share names. It's a hint: you still compare the fingerprint before trusting.
- **Portable:** everything the app writes goes next to the executable (`r3-data\` for the certificate, key and trusted servers, `r3-downloads\` for downloads). It never uses AppData, temp folders or the C: drive.
- **Passwords are never sent automatically.** The sharer tells people in person. QR codes and discovery carry only the address and certificate fingerprint.
- **The password never crosses the network, not even hashed.** The server keeps only `Argon2id(password, salt)`. Client and server prove they know it with SPAKE2, so an eavesdropper or a fake server can't test guesses offline.
- **Certificate pinning.** Clients trust a server only by its certificate fingerprint, checked by eye once with `r3 trust`. The login is also bound to that fingerprint, so a man-in-the-middle fails even if the check was skipped.
- **Sessions** are random 256-bit tokens, valid for 12 hours, only for the share and the device that logged in.
- **Wrong passwords:** after 5 failed attempts that device is locked out for 5 minutes; each later lockout lasts 10 minutes. Never permanent: a correct password, or an hour without failures, clears the record.
