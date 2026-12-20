---
name: "ui-craft-details"
description: "Use when building or reviewing a UI: nested corner-radius math, anti-AI-slop checks (Hallmark-style), and ten polished microinteractions with how to build them."
---

# UI craft details

Three sets of rules for making an interface look made, not generated. Apply them while building, and use them as a checklist when reviewing.

## 1. Nested corner radius (a button or image inside a card)

Goal: the inner corner and the outer corner share a centre, so the gap between them looks even all the way round the curve.

Step 1 - share the centre:
  inner radius = outer radius - padding
  e.g. card 12px radius, 4px padding -> button 8px radius.

Step 2 - count the border:
  inner radius = outer radius - border - padding
  Even a 1px border moves the centre. Card 12, border 1, padding 4 -> 7.

Step 3 - the exception (large gaps):
  - The concentric formula only works while the gap is small. With big padding it drives the inner radius towards 0 and the button looks sharp and wrong.
  - So never let it go below about half the card's radius:
      inner = max(outer - border - padding, outer / 2)
  - When the edges are far apart (the button is clearly its own object, not hugging the card), stop matching and use the button's own normal radius.
  - In short: tight padding = concentric, medium padding = floor at R/2, roomy padding = the element's own radius.

CSS helper:
```css
.card  { --r: 12px; --b: 1px; --p: 4px; border-radius: var(--r); border-width: var(--b); padding: var(--p); }
.card > .inner { border-radius: max(calc(var(--r) - var(--b) - var(--p)), calc(var(--r) / 2)); }
```
If the design uses sharp corners (radius 0), keep everything inside sharp too.

## 2. Anti-AI-slop check (from the Hallmark skill)

Hallmark (github.com/Nutlope/hallmark, MIT, by Together AI) is a Claude Code / Cursor / Codex skill that builds UI from a brief, runs slop-test gates, and has `audit` (report only, no edits), `redesign` (keep content, rebuild the look) and `study` (extract the design DNA of a URL or screenshot). Install in a project: `npx skills add nutlope/hallmark` (adding `-g` installs into the user profile, which is on C: on Windows, so prefer the per-project install if C: must stay clean).

When it isn't installed, check by hand. Gate tiers:
- Floor (never ship): poor text contrast, no visible keyboard focus, motion that ignores prefers-reduced-motion, invented facts or numbers, a layout that breaks on a phone.
- Reflex (model defaults; allowed only with a stated reason): an eyebrow label above every heading; tracked-out ALL-CAPS labels; one coloured or italic word in a headline; Inter + purple gradient by default; content chopped into identical rounded cards; a hero that doesn't fit the screen; an email sign-up bolted onto the end of every page; a page of empty frames or nothing but stock photos.
- Finish (polish, never blocks): spacing rhythm, nested radii (section 1), clickable text that wraps, icon alignment.
- Honest forms: never show 'Thanks!' unless something was actually sent.

Process worth copying: read the project's existing fonts and palette first; build and review the hero alone before the rest; check the page at several widths (e.g. 360 to 1440px); then review it fresh, as if someone else made it.

## 3. Ten microinteractions (ask for them by name)

Use one or two where they help. Every one needs a prefers-reduced-motion fallback, and each one is extra QA work, so don't sprinkle them everywhere.

1. Toggle squash - the knob stretches wider while sliding, then lands round. Animate width (or scaleX) up mid-transition, back at the end.
2. Hold to confirm - for destructive actions. Press and hold fills a progress ring or bar; releasing early drains it back and nothing happens. Use pointerdown/pointerup and a timed fill; keep a keyboard path.
3. Magnetic button - near the cursor, the button leans toward it and its label leans further. Translate by a fraction of the cursor offset (button ~0.2, label ~0.35), spring back on leave. Pointer devices only.
4. Tab pill glide - the active pill's leading edge moves first and the trailing edge catches up, so it stretches then settles. Animate left and right edges with slightly different delays or springs.
5. Skeleton handoff - the loading shimmer sweeps across and reveals the real content as it passes, instead of a hard swap. Mask or clip the content with the shimmer's position.
6. Button to progress - the button morphs into the progress bar, then back into the button (with a done state). Keep the same element; animate width, radius and content.
7. Origin-aware menu - a menu or popover grows from the button that opened it. Set transform-origin to the trigger's position, scale from ~0.95 and fade.
8. Search expand - the search icon unrolls into the input field and slides aside. Animate the width from icon size to field size; move the icon to the field's edge.
9. Velocity tilt - a dragged card or bubble tilts according to drag speed, then settles. Rotate by clamped velocity x a small factor; spring to 0 on release.
10. Liquid heart - a like heart fills from the bottom like a glass, sloshes, then settles. Animate a clipped wave shape's height plus a brief wobble.

General motion rules: short (150 to 300ms) for responses to a user's action, springs or ease-out for settling, nothing animated that the person didn't trigger unless it draws attention to something important.