# R3-Drive-V2

Share a folder from your PC to other PCs on the same local network. No internet, password-protected, stream or download files directly.

## Status

- **Step 1 (done):** folder listing, file serving with HTTP Range (seeking, resumable downloads), path-traversal protection.
- **Step 2 (done):** TLS with a self-signed certificate made on first run, SPAKE2 password login over Argon2id hashes, session tokens, wrong-password lockout, LAN binding, and a CLI client (`trust`, `shares`, `ls`, `get`).
- **Step 3 (done):** desktop app (Tauri 2) with LAN discovery, QR code, file browser, resumable downloads and in-app streaming, plus a portable release folder.
- **Step 4 (done):** Android app (Tauri 2 mobile): connect to a PC's shares, browse, download and stream. The phone doesn't share folders itself.

## Layout

```
crates/
  r3-core/   library: shares, safe paths, TLS, auth, HTTPS server and client (reused by the GUI and Android)
  r3-cli/    the `r3` command-line app
  r3-desktop/  the R3-Drive app (Tauri 2 window + Rust commands); gen/android is the Android project
  r3-ui/       the interface, written in Rust (Leptos) and compiled to WebAssembly; styling in style.css
scripts/
  setup-toolchain.ps1   one-time setup in the tools folder (nothing on C:): Rust, MinGW and the UI build tools
  setup-ui-tools.cmd    only the UI build tools (if the Rust toolchain is already set up)
  check.cmd             run all tests, log in logs\check.log
  build-desktop.cmd     build the desktop app (debug) and start it
  package.cmd           release build into dist\R3-Drive\ (portable folder)
  setup-android.cmd     one-time Android tools setup in the tools folder (JDK, SDK, NDK, Rust targets, tauri-cli)
  make-android-key.cmd  one-time: the Android signing key, in <tools folder>\android\keys
  build-android.cmd     signed release APK into dist\R3-Drive.apk (-Debug for a debug build)
```

## Toolchain (Windows, nothing on C:)

Uses the GNU toolchain (`x86_64-pc-windows-gnu`) with a portable WinLibs MinGW, so Visual Studio is not needed. One-time setup:

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\setup-toolchain.ps1 -RemoveOldC
```

This puts rustup, cargo, MinGW, build output (`<tools folder>\target`) and all build temp files in one tools folder. By default that is a `dev` folder on the drive this repo is on (repo on `E:` → `E:\dev`); pass `-DevRoot D:\somewhere` to choose another. The scripts remember the choice in the `R3_DEV_ROOT` user variable, and refuse `C:` to keep the system drive clean. Reopen VS Code afterwards. Build output lives outside the project because MinGW's `windres` (used for the app icon) can't handle spaces in paths.

## Desktop app

Double-click `scripts\build-desktop.cmd`. It builds the Rust UI with `trunk build --release` (in `crates\r3-ui`), then the app, and starts it. The window has a clean dark theme and its own title bar, and looks the same on every Windows version. No JavaScript is written by hand: the UI is Rust, and the only JS is the small loader Trunk generates and Tauri's own bridge.

- **Share tab:** add folders, give each a name and password, press *Start sharing*. It shows this PC's address, the certificate fingerprint and a QR code (address + fingerprint only).
  - *Friends can send files to this PC* (off unless you tick it, per folder) lets people in that folder send you files. They land in `r3-downloads\Received`, outside the shared folder, so nothing you share can be changed or replaced.
  - *Keep this PC awake while sharing* stops it from going to sleep; the screen may still turn off.
- **Connect tab:** nearby servers appear automatically (or type an address). The first time, compare the fingerprint with the sharing PC's screen, then trust it. Pick a share, enter its password, then:
  - **Look at files:** photos (JPEG, PNG, WebP, GIF, BMP, AVIF, and HEIC if Windows has its HEIF add-on), text files and PDFs open in the app.
  - **Watch and listen:** films and music play in the app, go on where you left off (*Continue watching*), and carry on with the next episode or song. Subtitle files next to a film (`Film.srt`, `Film.en.srt`, also VTT and ASS) are picked up. *Open in VLC* is there for formats Windows can't play, if VLC is installed.
  - **Save:** single files, several at once (*Select*) or whole folders. Downloads can be stopped and continued, and wait by themselves when the Wi-Fi drops.
  - **Send files** to the other PC, if its owner allows it for that folder.

Streaming goes through a small proxy on `127.0.0.1` with a random secret in the URL, so the in-app player (or VLC via *Copy stream link*) can seek while the real connection stays pinned and authenticated. WebView2's profile is kept in `r3-data\webview\`, not AppData.

For a portable copy, run `scripts\package.cmd`. It also makes `dist\R3-Drive.zip`, ready to send: it contains only the app files, never `r3-data` or `r3-downloads`. The build: it builds release versions of `R3-Drive.exe` and `r3.exe` into `dist\R3-Drive\`, together with `WebView2Loader.dll`, which the app needs beside it. Copy that folder anywhere (a USB stick works). On a PC that will share folders, double-click `Allow-LAN-Access.cmd` once: it opens only R3-Drive's ports (7878, 7879), only to devices on your local network, only on Private networks. Internet and other apps are unaffected; `Remove-LAN-Access.cmd` undoes it. It needs Microsoft's WebView2 runtime, which Windows 10/11 already include.

## Android app

The phone app connects to PCs that share folders: you scan the QR code on the PC's screen (or pick the PC from those found on the Wi-Fi), log in with the folder's password, then browse, download and stream. It doesn't share folders itself.

**Building (on the PC, once per new version):**

1. One time: `scripts\setup-android.cmd` installs the Android tools into the tools folder (nothing on C:).
2. One time: `scripts\make-android-key.cmd` makes the signing key in `<tools folder>\android\keys`. Android only installs an update over an older version when both are signed with the same key, so back that folder up and keep it private (it never goes in the repo). If it's lost, friends have to uninstall the app once before installing a newer one.
3. `scripts\build-android.cmd` builds `dist\R3-Drive.apk` (64-bit ARM, which covers almost every phone from the last ten years). Log: `logs\android.log`. For a newer version, raise `version` in `crates\r3-desktop\tauri.conf.json` first, so phones see it as an update.

**Installing on a phone:**

1. Copy `dist\R3-Drive.apk` to the phone: over USB (into *Download*), or any way you like to send a file.
2. On the phone, open the file (Files app → Downloads → `R3-Drive.apk`).
3. Android asks to allow installing apps from that source (your Files app or browser). Allow it, go back, and tap *Install*. Play Protect may say it doesn't know the app, because it isn't from the Play Store: tap *More details* → *Install anyway*.

With USB debugging on, `adb install -r dist\R3-Drive.apk` does the same from the PC (`-r` keeps the app's data when updating).

**Using it:**

1. On the PC: start R3-Drive, add a folder with a password on the *Share* tab, and press *Start sharing*. That PC needs `Allow-LAN-Access.cmd` run once (see above).
2. Connect the phone to the same Wi-Fi (not a guest network) and open R3-Drive. On Android 17 and newer it first asks to allow *Nearby devices*: tap *Allow*. Without it Android blocks the app from the Wi-Fi and every PC times out. If it was refused, the app offers *Open settings* (Permissions → Nearby devices).
3. Tap *Scan QR code* (Android asks for the camera the first time) and point the camera at the QR code on the PC's *Share* tab. The code is read on the phone; pictures never leave it. That's all the checking needed: the code carries the PC's addresses and certificate fingerprint (never a password), and the app connects only if the PC shows exactly that certificate. Or tap the PC under *PCs nearby*; the first time, the app asks you to scan its code or compare the fingerprint grid by eye. *Type the PC's address instead* works too.
4. The PC's shared folders are listed (one QR code per PC, whatever it shares). Tap a folder, enter its password (told in person) and tap *Open*.
5. Tap a file: *View* shows photos (HEIC too), PDFs and text, *Play* streams films and music, *Save* keeps a copy on the phone, and the arrow button hands a film to VLC or another player. Hold a file or folder to choose several, or to save a whole folder. Search and sort are at the top. Android's back button goes back a step.
6. Downloads go to *Internal storage › Download › R3-Drive* (the phone's own storage, no memory card needed; on Android 10 and older, the app's own folder). The downloads button at the top right shows progress. Saving goes on with the screen off; Android asks once whether the app may show a notification for it.
7. *Send files to this PC* appears in folders whose owner allows it. You pick the files in Android's own file picker; the app can read nothing else on the phone.

**The player:** built on Google's Media3 ExoPlayer. It reads MP4, MKV, WebM, AVI, MOV, TS and the usual audio files; the phone's hardware decodes the picture (H.264, H.265/HEVC, VP9, and AV1 where the phone has it). Sound the phone can't decode itself, such as Dolby (AC-3, E-AC-3), DTS and TrueHD in films, goes to an FFmpeg audio decoder bundled with the app, so MKV films play with sound. Seek with the bar or the 10-second buttons; the gear button picks the audio track and speed, the CC button subtitles (inside the file, or an SRT, VTT or ASS file next to it). Films go on where you left off, and the next episode follows by itself. Music keeps playing with the screen off or another app in front, with Android's usual media controls. Wide videos turn the screen sideways. If a file still won't play, *Open in another app* is there for it.

**Streaming:** the phone app streams through a small server inside itself that only listens on the phone (127.0.0.1). Each *Play* gets its own random link that opens that one file and stops working when you leave the folder. Each seek is a new request to the PC; only the newest few stay open, so jumping around a film many times never runs into the PC's limit of connections per device. The player runs in its own Android process, away from the one that holds your logins, and opens nothing but these links.

## Command line

```powershell
cargo test
cargo build --release          # outputs go to <tools folder>\target\release\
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
| GET | `/api/shares/{id}/thumb/{path}` | token | Small preview picture of a photo or film (Windows makes it) |
| PUT | `/api/shares/{id}/inbox/{name}` | token | Send a file to the PC, only if its owner allows it for that folder |

Send the token as `Authorization: Bearer <token>`, or `?token=<token>` for media players that can't set headers.

## Security design

- **Discovery** (UDP port 7879) only announces port, fingerprint and share names. It's a hint: you still compare the fingerprint before trusting.
- **Portable:** everything the app writes goes next to the executable (`r3-data\` for the certificate, key and trusted servers, `r3-downloads\` for downloads). It never uses AppData, temp folders or the C: drive.
- **Passwords are never sent automatically.** The sharer tells people in person. QR codes and discovery carry only the addresses and certificate fingerprint. Scanning the QR code trusts the PC only if its certificate matches the code.
- **Phone app:** the web page inside the app can't use the camera or other Android features itself. It asks the app's Rust side, which opens the scanner (and gets back only the QR code's text, still to be checked) or the player. The scanner and the player are private screens other apps can't open. The player plays only the app's own `127.0.0.1` stream links, runs in a separate process (a crash or a hostile file in a decoder can't reach the logins), and its FFmpeg build has audio decoders only. Android backups of the app's data are off.
- **The password never crosses the network, not even hashed.** The server keeps only `Argon2id(password, salt)`. Client and server prove they know it with SPAKE2, so an eavesdropper or a fake server can't test guesses offline.
- **Certificate pinning.** Clients trust a server only by its certificate fingerprint, checked by eye once with `r3 trust`. The login is also bound to that fingerprint, so a man-in-the-middle fails even if the check was skipped.
- **Sessions** are random 256-bit tokens, valid for 12 hours, only for the share and the device that logged in.
- **Wrong passwords:** after 5 failed attempts (on all folders together) that device is locked out for 5 minutes; each later lockout lasts 10 minutes. Never permanent: an hour without failures clears the record. A correct password clears only the failures on that folder, so knowing one folder's password gives no extra guesses at another's.
- **Turning sharing off** closes every connection at once, even in the middle of a file. *Apply changes* disconnects only the people in a folder that was removed, moved or given a new password.
- **The app's own data is never shared.** `r3-data` (with the private key) is hidden and unreachable even if a folder or drive that contains it is shared.
- **Sending files to a PC** is off until its owner turns it on for a folder. Files only ever go into `r3-downloads\Received`, under a cleaned-up name and never over an existing file. They are marked as coming from another computer, so Windows warns before running one, and the app never opens them by itself. Only a few can arrive at once, and at least 1 GB of the disk always stays free.
- **Files from others are opened with care.** Text is shown as plain text, never as a web page. On the phone, PDFs are drawn in an isolated process without network, files or permissions, and HEIC photos in a separate one. On Windows, HEIC and PDF go through Windows' own readers.
- **Unfinished downloads** continue only if it is the same, unchanged file from the same PC and folder. Another file with the same name is saved separately.

## Third-party software in the phone app

Besides the Rust crates (see `Cargo.lock`), the Android app includes:

- [Media3](https://developer.android.com/media/media3) (ExoPlayer, UI, session) and [CameraX](https://developer.android.com/media/camera/camerax), from Google, Apache-2.0.
- [ZXing](https://github.com/zxing/zxing) core (QR code reader), Apache-2.0.
- [media3-ffmpeg-decoder](https://github.com/putdotio/media3-ffmpeg-decoder) by put.io: Media3's FFmpeg audio module (Apache-2.0) built with [FFmpeg](https://ffmpeg.org), which is licensed under the LGPL 2.1 or later; this build has no GPL or non-free parts. The FFmpeg source it was built from is published next to it on Maven Central as `io.put:media3-ffmpeg-decoder:<version>`, file `media3-ffmpeg-decoder-<version>-ffmpeg-source.tar.xz`; the version used is in `crates/r3-desktop/gen/android/app/build.gradle.kts`. FFmpeg's licence text and build details are inside the APK under `META-INF/media3-ffmpeg-decoder/`.

## Downloads

Ready-made builds are on the [Releases](https://github.com/Raquib1011/R3-Drive-V2/releases) page: `R3-Drive.zip` for Windows (extract and run `R3-Drive.exe`, no installation) and `R3-Drive.apk` for Android phones. Each release lists the SHA-256 checksums of its files.

### "Windows protected your PC"

The Windows app isn't code-signed yet, so Windows may show this warning the first time you open it. Click *More info* → *Run anyway*. The warning means Windows doesn't know the publisher, not that it found something harmful.

To check that you have the real file, download it only from the Releases page and compare its checksum with the one listed there:

```powershell
Get-FileHash .\R3-Drive.zip -Algorithm SHA256
```

If they differ, don't run it. The Android app is signed with the project's own key, so a phone only accepts updates signed with that same key.

## Privacy

This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it.

R3-Drive only talks to devices on your own local network, and only when you use it: when you turn sharing on, look for nearby PCs, or connect to one. It has no accounts, telemetry, ads or update checks, and never contacts the internet.

## Fonts

The interface bundles [Rubik](https://github.com/googlefonts/rubik) and [DM Mono](https://github.com/googlefonts/dm-mono), both under the SIL Open Font License 1.1. Their licence texts are next to the font files in `crates/r3-ui/fonts/`.

## Licence

R3-Drive is licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT License ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution you intentionally submit for inclusion in this project, as defined in the Apache-2.0 licence, is dual licensed as above, without any additional terms or conditions.
