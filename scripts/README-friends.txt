R3-Drive - share folders between PCs on the same Wi-Fi
========================================================

No installation needed. Extract this folder first (don't run it from inside the zip).

FIRST START
  Windows may say "Windows protected your PC". The app isn't code-signed yet.
  Click "More info" -> "Run anyway".

TO SHARE A FOLDER (on the PC that has the files)
  1. Double-click Allow-LAN-Access.cmd once and click Yes on the admin prompt.
     If it asks to set your Wi-Fi to Private, click Yes only for your home Wi-Fi.
     This only opens R3-Drive's ports to devices on your own network.
     Internet and other apps are not affected. Remove-LAN-Access.cmd undoes it.
  2. Open R3-Drive.exe -> Share tab -> add a folder, a name and a password ->
     Start sharing.
  3. Tell people the password in person. The app never sends it anywhere.
  4. If you want people to be able to send you files, tick "Friends can
     send files to this PC" for that folder. They arrive in r3-downloads\Received.

TO OPEN A SHARED FOLDER (on another PC on the same Wi-Fi)
  1. Open R3-Drive.exe -> Connect tab. The other PC appears under "Nearby",
     or type the address it shows (like 192.168.0.181).
  2. Check that the fingerprint matches the one on the sharing PC's screen,
     then trust it.
  3. Enter the password. Double-click a photo, PDF, text file, film or song to
     open it. Save keeps a copy; Select lets you save several files or whole
     folders at once.

GOOD TO KNOW
  - Everything the app saves stays in this folder (r3-data, r3-downloads).
  - Before giving this folder to someone else, delete r3-data and r3-downloads.
    r3-data holds your own private certificate key.
  - Films go on where you stopped. If a film has no picture or no sound, install
    VLC (free): an "Open in VLC" button then appears.
  - 5 wrong passwords lock that device out for 5 minutes (10 after that).
