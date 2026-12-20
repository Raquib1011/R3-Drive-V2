Restyle R3-Drive (PC + Android) to the "Tactile" design. Unzip the attached R3-Drive-Tactile-mockups.zip into docs/design/tactile/ and read docs/design/tactile/DESIGN.md first. It has the tokens, the depth and folder rules, every screen, and the motion. The PNGs show the target look, and the html/ files are static references to copy values from (not code to ship).

Also copy docs/design/tactile/skill/ui-craft-details/SKILL.md to .claude/skills/ui-craft-details/SKILL.md in this project (skip it if /skills already lists ui-craft-details), and follow it while building and reviewing the UI.

Rules from CLAUDE.md still apply:
- UI is Rust (Leptos) + CSS only: no hand-written JS.
- Never write to C:.
- Passwords are never sent, shown or put in QR codes.
- The lockout stays 5 tries -> 5 min, then 10 min, never permanent.
- Don't commit or push: I do git myself.
- The app must work offline: bundle the fonts from docs/design/tactile/fonts/ through Trunk, never load Google Fonts. Add Rubik's OFL licence file next to the fonts.

Work in parts. After each part:
1. Run scripts\check.cmd.
2. Build the desktop app and the Android APK.
3. Check the PC window at 1100x740 and at the 820x560 minimum, and the phone layout at 360 and 412 px wide.
4. List the files you changed, then stop for me to review.

Part A: foundation
- Replace the tokens in crates/r3-ui/style.css with DESIGN.md's tokens, depth styles, radius scale and type.
- Bundle Rubik and DM Mono.
- Add the folder-colour helper: colour index = first byte of the share UUID % 6. Use it on both PC and phone.
- Add file-type icon tiles (folder, video, image, audio, text, other).
- Make every button use the key style with the press-down effect.
- Remove all ALL-CAPS / letter-spaced labels.

Part B: PC screens (share.rs, connect.rs, main.rs)
- Build the Share tab and Connect tab as described in DESIGN.md and shown in png/PcShare.png and png/PcBrowse.png.
- Keep every existing function: add, edit and remove shares; Browse; password; port (moved under "Advanced"); start, apply and stop; addresses; the 8x4 fingerprint grid; QR; Nearby; type an address; trust dialog; password dialog; browse; Play; Download; Save to; the player; Copy stream link; downloads.
- Also:
  - When an IP is locked out, show "Too many wrong passwords. Try again in m:ss" with a live countdown, and disable Open until it ends.
  - Add a show/hide toggle to password inputs.
  - Shorten long paths in the middle with an ellipsis.
  - Disable Start sharing until every folder has a 6+ character password, and say which folder is missing one.
  - Add filter and sort (name, size, date) and a grid/list toggle in folders.
  - Show download speed and time left.
  - Empty states: no folders -> "Add a folder". No PCs found -> same Wi-Fi (not guest), and run Allow-LAN-Access.cmd once on the sharing PC.
  - Keyboard: arrows move the selection, Enter opens or plays, Ctrl+S saves, Backspace goes up a folder.

Part C: phone (mobile.rs, ScanActivity.kt)
- Build the home screen, the folder screen with the bottom action bar (replacing today's action sheet), the password, trust and downloads screens, and the scanner restyle, as in DESIGN.md and png/PhoneHome.png and png/PhoneFiles.png.
- Keep the Android 17 Nearby-devices permission flow and all current actions: Play in the app's player, Open in another app, Download.

Part D: motion, then "Who's here"
1. Add the motion from DESIGN.md:
   - key press
   - toggle squash on the sharing switch
   - hold to confirm on "Stop sharing" and on removing a folder while sharing (with a keyboard path)
   - striped download progress
   - panels rising in

   All of it stops under prefers-reduced-motion.
2. Then "Who's here" on the PC Share tab:
   - Add a server-side list of active sessions: client IP, share, what it's doing (browsing a folder / streaming or downloading a file name), last activity. Expire entries with the session or after 2 min idle.
   - Expose it to the PC's own UI only, through a Tauri command, never over the network API.
   - No device names, nothing new sent to clients, and no change to auth, sessions, lockout or TLS.
   - Add tests.
   - The same data fills the "N watching" text on folder cards.
