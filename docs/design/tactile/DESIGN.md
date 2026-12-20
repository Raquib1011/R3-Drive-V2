# R3-Drive "Tactile" design spec

This folder is the reference for R3-Drive's new look. The owner picked the
**Tactile** style: chunky, pressable controls, and shared folders drawn as real
folders in their own colours. It works the same on Windows 10/11 and Android.
It uses no glass or blur effects, and nothing depends on the OS version.

- `png/`: the four mockups at 2x (PC 1100x740, phone 390x844). They show what
  it should look like.
- `html/`: the same four screens as static HTML/CSS. Open them in a browser and
  copy values from them. They are mockups, not app code: the app's UI stays Rust
  (Leptos) + CSS, with no hand-written JS.
- `fonts/`: Rubik (variable, Latin) and DM Mono 500 (Latin), both SIL Open Font
  License. Bundle them with the UI. The app must work offline, so never load
  Google Fonts.
  - DM Mono's licence is included. Add Rubik's OFL text next to it (Rubik is
    OFL 1.1, by Hubert and Fischer).
  - If you need non-Latin glyphs, use the full font files.

The mockups use sample data (Movies, Series, RAQUIB-PC and so on). The real app
shows real data.

## Tokens

```css
:root {
  /* ground and surfaces */
  --bg: #24221F;          /* window */
  --surface: #34312C;     /* raised cards, panels */
  --surface-hi: #45413A;  /* selected tile */
  --key: #3B3833;         /* secondary buttons */
  --key-2: #4A463F;       /* tertiary buttons */
  --inset: #2E2B27;       /* sunken wells: progress pill, "who's here" rows */
  --track: #1C1A17;       /* progress track */
  --edge: #171513;        /* the hard bottom edge under raised things */

  /* text */
  --ink: #F4EFE6;
  --ink-2: #D6CEC2;
  --muted: #A79E91;       /* passes 4.5:1 on --bg and --surface */
  --on-color: #24221F;    /* text on coloured keys and folders */

  /* action colours */
  --coral: #FF6B4A;  --coral-edge: #9E3A24;   /* main action: Play, Scan, Hold to stop */
  --mustard: #F2C14E; --mustard-edge: #9C7A25;/* current tab, Save */
  --live: #7ED9A0;   --live-ink: #9FE6B8;     /* sharing is on, connected */

  /* folder colours: a share's colour comes from its share id (see below) */
  --f1: #F2C14E; --f1-edge: #9C7A25;  /* mustard */
  --f2: #8EC5E8; --f2-edge: #4F7F9C;  /* sky */
  --f3: #F2A3B5; --f3-edge: #A35F70;  /* pink */
  --f4: #B9D86E; --f4-edge: #6E8A2E;  /* lime */
  --f5: #C3A6F2; --f5-edge: #6E55A3;  /* lilac */
  --f6: #F7B27A; --f6-edge: #A5672F;  /* peach */

  /* file-type icon tiles */
  --t-folder: var(--f1); --t-video: var(--f2); --t-image: var(--f3);
  --t-audio: var(--f4); --t-text: #D6CEC2; --t-other: #A79E91;

  --font: "Rubik", system-ui, sans-serif;
  --mono: "DM Mono", ui-monospace, monospace;

  --r-xs: 8px; --r-sm: 12px; --r-md: 16px; --r-lg: 20px; --r-xl: 26px;
}
```

### Depth, which is the whole style

- **Raised** (cards, panels):
  `box-shadow: inset 0 1px 0 #ffffff14, 0 4px 0 var(--edge), 0 8px 18px #0006`.
- **Key** (any button):
  `box-shadow: inset 0 1px 0 #ffffff2a, 0 4px 0 <edge>`.
  - The edge is `--edge`, or the colour's own `-edge` on coloured keys.
  - `:active`: `transform: translateY(3px)` and the shadow drops to
    `0 1px 0 <edge>`, so the key visibly presses down.
  - 80 ms ease-out. No hover lift.
- **Sunken** (progress pill, live rows, the switch track):
  `box-shadow: inset 0 2px 5px #0005`.
- **Folder shape:** a tab (about 42% wide, 16px tall, top corners
  `--r-sm`) above a body with radius `0 16px 16px 16px`, in the folder's colour,
  with `0 5px 0 <folder-edge>` under it. Text on it is `--on-color`.
- **Nested corners:**
  - `inner = max(outer - border - padding, outer / 2)`.
  - An element far from its container's edge uses its own radius.
  - Use only the `--r-*` scale.

### Folder colour

A share's colour index is `first byte of the share's UUID % 6`. The PC and every
client compute the same colour from data they already have, so nothing changes
in the protocol and both sides always match. Use the colour everywhere that
share appears: folder card, chips, side list dot, breadcrumbs, download rows.

### Type

- Rubik 400/500/600/700/800.
  - Body 14px (16px on phone; inputs at least 16px so Android doesn't zoom).
  - Titles: 28px/800 (PC hero), 24px/800 (folder title), 18-20px/700
    (sections).
- DM Mono 500 for addresses, paths, sizes, fingerprints and percentages.
- Sentence case everywhere. No ALL-CAPS or letter-spaced labels.

## Screens

### PC, Share tab (`crates/r3-ui/src/share.rs`); mockup: `PcShare`

- **Hero panel (raised, `--r-xl`):** the big sharing switch on the left, title
  and address in the middle, QR on the right.
  - The switch is mint and on when sharing. It starts and stops sharing. When
    on, turning it off needs **hold to confirm** (see Motion).
  - Title: "N folders, ready for friends" when on. When off: "Share folders" plus
    the existing "tell people the password in person" line.
  - Address: a light "printed label" chip, `--ink` background, mono, rotated
    -1.5deg, with a hint next to it. List every address the PC has.
  - Fingerprint: **keep the 8x4 grid** the app uses today, so it matches the
    grid on the other device. Style each cell as a small mono chip.
  - QR: on a light card rotated 2deg with a hard shadow. It still holds the
    address and fingerprint only, never a password.
- **"Folders on the shelf":** a grid of folder shapes, one per share.
  - When sharing, a folder shows name, path (mono, ellipsis), "Password set" and
    the activity text.
  - When not sharing, or when editing, the same folder shape becomes the form:
    - name input ("Name others will see")
    - path with a Browse key
    - password input with a show/hide toggle
    - a remove button
  - Inputs sit on a slightly darker fill inside the folder colour.
  - "+ Add a folder" is a key in the section header. The empty state is one big
    dashed folder outline with "Add a folder".
- **"Who's here":** sunken rows, each with a live dot, the client's IP (mono)
  and what it's doing. This needs server support (Part D in the prompt). Until
  that's done, hide the section rather than fake it.
- **Footer:**
  - "Advanced: port 7878" text button that opens the port field.
  - The coral key "Hold to stop sharing", or "Start sharing" when off.
  - "Apply changes" only when there are unsaved edits.

### PC, Connect tab (`crates/r3-ui/src/connect.rs`); mockup: `PcBrowse`

- **Left rail:** Share/Connect keys (the current one is mustard). Below them:
  - the PCs found on this Wi-Fi (name, plus "Trusted" or "New")
  - under the selected PC, its shared folders as rows with their colour dot
  - "Type an address" at the bottom of the rail.
- **Main area:**
  - breadcrumb (`Movies > Marvel`, last part 28px/800) and a "Find in this
    folder" filter
  - a grid of file tiles (4 columns at 1100px): type icon tile, name (2 lines,
    clamped), size in mono
  - the selected tile gets `--surface-hi` and shows Play (coral, media only)
    and Save (opens "Save to..." with a folder picker)
  - double-click or Enter opens a folder or plays media
  - keep a list view toggle for big folders (row layout, same colours)
  - sort: name / size / date.
- **Bottom download pill (sunken, fully round):**
  - current file name, striped mustard progress, "46%, 1 min" in mono, and a
    "Downloads" key that opens the full list (speed, time left, Open folder).
  - Hide the pill when nothing is downloading.
- **Dialogs** (trust fingerprint, password, player): raised panels in
  `--r-xl` with key buttons.
  - Password errors show "Too many wrong passwords. Try again in m:ss" with a
    live countdown when locked out.
  - Empty states say what to do: same Wi-Fi (not a guest network), and run
    Allow-LAN-Access.cmd once on the sharing PC.

### Phone, home (`crates/r3-ui/src/mobile.rs`); mockup: `PhoneHome`

- Header: R3 coral key-logo, "R3-Drive" 23px/800, and a downloads key with a
  count badge.
- A big coral key: "Scan the PC's code / It's on the PC's Share screen".
- "Nearby PCs": raised cards with the PC name, "Trusted" (mint) or "New"
  (mustard), and its folders as coloured folder-tab chips.
  - Tapping a chip goes straight to that folder's password.
  - Tapping the card opens the PC.
- The download pill at the bottom while something downloads.
- "Type the PC's address" as a full-width key.
- The Android 17 Nearby-devices permission notice keeps its logic, styled as a
  raised card.

### Phone, inside a folder; mockup: `PhoneFiles`

- Back key, small "PC, Share" line, folder title 24px/800.
- 2-column tile grid with the same tiles as the PC. The selected tile gets a
  2px coral outline.
- Tapping a file selects it and raises the **bottom action bar** (a raised
  panel, top corners `--r-xl`):
  - file name and size
  - Play (coral, wide; only for media)
  - Save (mustard)
  - an icon key for Open in another app.

  This replaces today's action sheet. Tapping the same tile again, or Back,
  dismisses it.
- The password sheet, trust sheet and downloads screen use the same raised
  panels and keys.

### Phone, QR scanner (Kotlin `ScanActivity.kt`)

- Coral corner brackets instead of the white rounded square.
- A thin coral line sweeps down the frame (static under reduced motion).
- A coral "Cancel" key at the bottom.
- Keep the existing logic and permissions.

## Motion

All motion is CSS. Everything stops under
`@media (prefers-reduced-motion: reduce)`.

- **Key press:** translateY(3px) plus a smaller shadow, 80 ms.
- **Toggle squash:** while the sharing switch moves, the knob stretches to about
  1.3x width, then lands round. 220 ms.
- **Hold to confirm** ("Stop sharing", and removing a shared folder while
  sharing):
  - Press and hold about 1 s; a darker fill sweeps across the key.
  - Releasing early drains it back and does nothing.
  - Keyboard: hold Space or Enter the same way.
  - The label says "Hold to stop sharing".
  - Leptos tracks pointerdown/pointerup and a timer; the fill is a CSS
    transition on a custom property.
- **Download progress:** striped bar, with the stripes sliding slowly; static
  under reduced motion.
- **Panels and sheets:** rise 8px and fade in, 180 ms.

Nothing else moves.
