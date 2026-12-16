# Liquid Glass controls: design decisions and implementation guide

Use the **Access Control dock** as the reference for a floating, draggable two-tab control in DataNexa. The most important rule is to **keep selection, motion, and optics independent**. A stretched lens must not change the drop target. A moving highlight must not change the rim. A stronger blur must not require a more opaque tint.

If you have no prior conversation context, read [Design intent](#design-intent) first. For feedback on an existing control, use the [tuning guide](#tuning-guide). For a different control, follow the [extension rules](#extension-rules). Evaluate the result against the [acceptance criteria](#acceptance-criteria).

## Design intent

**At rest, the user should notice the selected destination first. During a drag, the user should feel that they picked up a piece of glass. After release, attention should return to the content.** A beautiful still image is not enough: the material must remain convincing as a row scrolls underneath it and the pointer changes direction.

These preferences came from the Access Control design review. Carry the intent into related controls; the dimensions, coefficients, and timings below are the reference for this dock, not universal constants.

| Preference | What good looks like | Reject this alternative |
| --- | --- | --- |
| Quiet at rest | The neutral pill identifies the selected area; the blue icon and label carry the accent. A thin, continuous rim and soft shadow separate the dock from the list. | Blue on blue, a bright outline around the selected tab, a permanent light spot, or an idle shimmer. |
| Clear glass with visible thickness | A moving divider bends near the rim and relaxes toward the center. Color and broad shapes pass through; fine background text does not compete with the labels. | A flat translucent fill, uniform frost, a white border standing in for refraction, or a sharp copy of a row beneath its blurred image. |
| A physical change on pickup | The gray fill gives way to a clear lens above the icons. The lens grows past both rails. The whole dock rises just enough to suggest weight. | Making the gray pill larger, zooming the entire panel, or clipping the lens to the dock's height. |
| Motion follows the hand | Slow movement produces little strain. A flick leaves a trailing edge. Stop **without releasing** and the lens briefly grows taller, then settles under the stationary pointer. | Playing the same bounce on every move, stretching the text, or waiting for release to start the rebound. |
| Light follows presence | The moving reflection appears where the pointer enters and fades where it leaves. The fixed rim remains. | A reflection that flies home, disappears on an inside release, or makes the whole glass fade on exit. |
| Predictable control | The destination is obvious before release. The user can reverse course without changing the page. Both docks look related even when their panels differ. | Switching on every midpoint crossing, moving the hit target with the spring, or sizing each dock as a percentage of its own panel. |

**Resolve trade-offs in this order:** correct action and accessible input, readable content and reachable controls, stable layout, then optical richness and motion. If a narrow panel cannot accommodate a dramatic rebound, reduce the visual excursion or reserve space. Do not move the target, hide a label, or let the last item become unreachable to preserve the effect.

## Start here

| Change requested | Start with | Preserve |
| --- | --- | --- |
| Size, spacing, paired alignment | [Dock CSS](../src/components/liquid-glass/liquid-glass-dock.css), [workbench layout](../src/future-glass.css) | Shared dimensions, bottom anchor, scroll clearance |
| Refraction, blur, double images | [LiquidGlassLens.tsx](../src/components/liquid-glass/LiquidGlassLens.tsx) | Map alignment, sampling margin, separate dock and slider filters |
| Drag, click, rebound, glint | [LiquidGlassDock.tsx](../src/components/liquid-glass/LiquidGlassDock.tsx) and dock CSS | Release semantics, keyboard focus, independent timers |
| Page integration | [AccessControlView.tsx](../src/features/access/AccessControlView.tsx), [i18n.ts](../src/i18n.ts) | Permission handlers, counts, empty states, both locales |

**Production code is the reference for current behavior.** The standalone `docs/access-glass-demo.html`, when available, records the approved interaction prototype. It predates the compact layout, revised filter chain, and fading glint. Do not copy it over the React implementation.

For a new page, follow the [project review workflow](../AGENTS.md#ui-design-language): inspect nearby controls, review a standalone mockup first, then integrate it into the real panel. Reuse existing tokens and controls. This dock is not a replacement for every button, switch, or tab bar.

## What changed between prototype and production

1. **Prove the gesture before integrating it.** The prototype established a neutral resting pill, clear raised lens, elastic drag, and independent left/right navigation. A blue pill behind blue icons made the selection unnecessarily heavy.
2. **Fit the smaller panel, not the browser viewport.** At the [1180 × 760 desktop default](../src-tauri/tauri.conf.json), the sidebar, workspace padding, and column gap leave roughly 560 px and 340 px for the two panels. The 212 × 66 px prototype became 184 × 56 px on **both** sides. The motion timings did not shrink with it.
3. **Recheck optics in the host.** A smaller radius narrowed the original proportional refraction band. Production panels also have their own translucent backdrop filter. Widening the band and changing how the sampled pixels are composited address different problems. Increasing tint alone obscures the content without fixing either one.
4. **Tune one phase at a time.** A long click hold was mistaken for a slow release. Shortening every transition made the control feel rushed. Only the click hold needed to change, from 380 to 260 ms. The drag hold and return durations stayed at their original values.

## Layout and integration contract

- Import `LiquidGlassDock` from `src/components/liquid-glass/LiquidGlassDock`, not from a feature module. Add `liquid-glass-dock-host` to the layout that needs `--dock-clearance`. Pass `panelId`, the localized `label` and `tabs`, the controlled `index` and `onChange`, and a `scrollSelector` matching the active scroll container inside that panel. Keep page-specific selectors, tab IDs, and data loading in the consuming feature.
- `AccessPanel` owns the content and pairs a stable `panelId` with its dock. Render the dock via a portal to `document.body`, above the app shell but below dialogs. Use the tab panel's viewport rectangle for horizontal centering and a 16 px bottom inset. Follow the stage entrance transform and resize; scrolling the list must not move the dock. Raising `z-index` inside an `overflow: hidden` ancestor cannot prevent a clipped shadow. Keep both panels on the same grid row so different header heights never shift the docks.
- Size the dock from its slots, not from the available panel width. With 4 px padding and 88 × 48 px targets, two tabs measure 184 × 56 px and five measure 448 × 56 px. The raised lens is 104 × 70 px before animation, extending 7 px above and below the dock. Do not clip the lens or the dock shadow at the panel or scrollport boundary. Check both at rest and during maximum rebound.
- Give the scrolling flex children `min-height: 0`. Set **both** `padding-bottom` and `scroll-padding-bottom` to `dock height + bottom offset + 16px` (currently 88 px). Padding makes the last row reachable; scroll padding helps keep focused controls visible. Route wheel input over the dock to its visible `.page-scroll-list`, not the other panel. Leave Ctrl+wheel alone.
- The two docks are independent: subjects (tokens/plugins) and permissions (databases/tools). Keep the selected index in the parent. Hide inactive lists rather than remounting them on every tab switch. Do not mutate permission data during preview, or reset the other dock when switching subjects.
- Use a 20 px icon above a short 11 px label. Supply full accessible names, localized in `zh-CN` and `en`. Keep counts in the current section heading, not in the pill. `LiquidGlassDock` supports equal-width tabs. The [Settings experiment](../src/features/settings/SettingsView.tsx) uses five, routes wheel input to `.settings-stack`, and places the preview badge beside the JDBC drivers heading rather than inside the dock.

## Rendering: one job per layer

| Layer | Responsibility |
| --- | --- |
| `.liquid-glass-dock::before` | Sample the list, apply the dock lens and saturation, then tint. Do not blur the entire navigation element. |
| `.liquid-glass-dock::after` | Persistent inset rim highlights. Keep these independent of pointer presence. |
| `.liquid-glass-dock-glint` | A separate pointer-following radial reflection. Animate opacity, not its position on exit. |
| `.liquid-glass-slider` | Neutral selection fill behind the buttons at rest. While raised, remove the fill and move above the buttons. |
| `.liquid-glass-slider-lens` | Transparent enlarged lens with its own displacement map, rim, and shadow. No dock blur or opaque backing. |
| Buttons | Stable hit targets, icons, text, focus, and selected/preview colors. Never apply spring deformation to the buttons themselves. |

Decorative layers use `pointer-events: none`. Resting tint alpha is **0.18 light / 0.30 dark**; neutral selection alpha is **0.13 / 0.16**. These are fill alphas, not `opacity` on the whole dock. Preserve the theme's `--ink`, `--glass-edge`, and `--bg`. The active color belongs to the icon and label.

### Capsule refraction

Each `LiquidGlassLens` measures its **own immediate parent** with `ResizeObserver`. Keep it directly inside the element it filters. Give each instance a unique SVG ID. Generate a 2× canvas map from untransformed layout dimensions, not the animated bounding box. CSS transforms should never regenerate the texture during a drag.

1. In map pixels, let `r = h / 2`. For each pixel center `(x, y)`, the closest point on the horizontal spine is `(clamp(x, r, w - r), r)`. Its offset gives a normal along both rails and both round caps. Stretching a circular image produces the wrong normals. This geometry assumes `width >= height`.
2. Encode inward offsets in red and green around neutral `0.5`, with full alpha and `colorInterpolationFilters="sRGB"`. The current edge profile uses an exponential term plus a gentler linear term. `rimWidth = max(6.5, height / 16)` is a **decay distance in CSS pixels**, not a hard edge. Account for the 2× map when evaluating it.
3. `feDisplacementMap` scale is 30. The map encoder also divides offsets by that scale, so increasing both values does **not** directly increase the bend. Change the falloff for a broader band, or the profile amplitude for stronger displacement. Keep peak offsets within the representable half-scale range.
4. Use `filterUnits="userSpaceOnUse"`. Keep `feImage` at `(0, 0)` with the element's exact CSS width and height. Expand **only the filter region** on all sides by `scale / 2 + 3 × blur`: 24 px for the dock, 15 px for the slider. Negative filter origins matter. Resizing the map to match the padded region shifts the optics.

### Blur and compositing

The dock uses `SourceGraphic → feDisplacementMap → feGaussianBlur (σ = 3, duplicate edges) → feComposite over a theme-colored feFlood → CSS saturate(170%)`. The flood supplies color where the filtered image has missing alpha; it is **behind** the filtered result, not a solid overlay. The raised slider uses displacement alone.

If a crisp row appears underneath a refracted duplicate, inspect ancestor backdrop filters, sampled alpha, and layer order before changing opacity. The production chain is designed to prevent the unfiltered row from showing through transparent samples. Verify in the target WebView; a successful build cannot establish how a compositor renders nested glass.

Keep CSS `blur(3px) saturate(170%)` as the dock fallback, not a second blur after the SVG filter. If backdrop filtering itself is unavailable, use the existing high-opacity tint fallback. Keep navigation functional without SVG support. Check filter IDs, map loading, and `data-refractive` before changing the algorithm. Do not relax the app's content security policy to enable an effect.

## Interaction and motion

- **Click the other tab:** commit immediately, raise the lens for 260 ms, and apply a signed 16 px spring impulse. The hold overlaps horizontal travel; do not wait for the slide to finish before starting it.
- **Press the selected tab:** accept only the primary pointer and main button. Capture that pointer, clear any pending hold, and retain the grab offset. Use the slider's unscaled `offsetWidth` for travel. Disable position transitions while dragging.
- **Drag:** clamp progress in slot units to `[0, N - 1]` and preview the nearest index. Update `--progress` and `data-preview` without changing `aria-selected` or the actual page. Use the final pointer-up coordinate, not just the last move event. Drag across all five Settings tabs and verify that intermediate pages never load.
- **Release:** clear capture and preview, hold the lens for 180 ms, commit only if the target changed, and focus the target without scrolling. Dragging back to the original side must not switch pages. Escape, lost capture, and window blur cancel without committing.
- **Highlight:** hidden until entry. Update `--glint` as a percentage of the transformed dock rectangle. While captured, hit-test with `elementFromPoint` because move events can arrive outside the capsule. On exit, clear `data-glint` but **keep the coordinate**; fade at the last position. Releasing inside must not reset it.
- **Keyboard:** preserve `tablist`, `tab`, `tabpanel`, associated IDs, roving `tabIndex`, Left/Right, Home, and End. Suppress the focus ring only for pointer input; restore keyboard focus indication on keydown. Respect reduced motion: no spring, lift, timed hold, or animated transitions.

| Motion | Production setting |
| --- | --- |
| Whole dock lift | `translateY(-2px) scale(1.025)`; transform 280 ms, shadow 260 ms |
| Slider travel / snap | 380 ms, `cubic-bezier(.24,.96,.28,1.12)` |
| Lens expansion / return | `scale(.85,.68)` ↔ `scale(1)`; 240 ms, `cubic-bezier(.22,.9,.3,1.16)` |
| Lens opacity / resting fill | 120 ms / 160 ms |
| Glint entry / exit | 120 ms / 280 ms; no default hot spot |

### Elasticity without changing the drop target

Use CSS `translate` for logical travel and a separate `transform` for spring deformation. The inner lens owns its own expansion transform. This prevents one animation from overwriting another.

`createJelly` drives two damped springs with signed motion for the trailing edge and absolute motion for stretch. Reverse the stretch impulse on a direction change. The reference uses stiffness **640**, damping **14**, input gain **1.5**, a maximum time step of **32 ms**, and normalized values clamped to `[-1, 1]`. Maximum tail offset is 16 px. Positive stretch widens by up to 30% and compresses vertically by 16%; rebound narrows by up to 16% and rises vertically by 20%.

Keep transient state in refs and CSS properties rather than re-rendering the permission lists every frame. Stop `requestAnimationFrame` when both springs settle. Clean up observers, event listeners, scheduled frames, and hold timers on unmount. A new drag must cancel the previous timer.

## Tuning guide

First reproduce the complaint in the same host, theme, window size, display scale, and gesture. Compare against the current dock with the **same background at the same scroll position**. Use a row with text, a thin divider, and a colored icon: text exposes duplicate images, the divider reveals distortion, and the icon shows whether color still passes through. A blank background cannot answer these questions.

Change one **perceptual property** per comparison. Update dependent values together, such as blur and its sampling margin, but keep unrelated knobs fixed. Keep the previous settings until the change is reviewed. Ask which phase feels wrong if a description could mean several things.

| Feedback or symptom | First experiment | What must stay unchanged |
| --- | --- | --- |
| “It looks thinner after resizing.” | Confirm the SVG path is active. If bending is confined to a hairline, widen `rimWidth`. If the band is wide enough but the divider barely moves, adjust displacement amplitude instead. | Tint, blur, and the undistorted center. Do not stretch the map. |
| “It is too transparent.” | Ask whether **detail** is too legible or the **fill** is too faint. For detail, check for duplicate text first, then tune dock blur. For fill, compare host surfaces before adjusting the relevant theme's `--mist`. | Button opacity, neutral selection contrast, and the clear raised lens. |
| “There is a blurry shadow but the original letters are still sharp.” | Inspect the stacking order, ancestor backdrop filters, and missing alpha. Compare the SVG result with CSS fallback in the host. Confirm only the processed background is visible inside the capsule. | Do not hide a compositing defect with a darker tint or two successive blurs. |
| “The bottom or right edge is straight.” | Check all four sampling margins, negative filter origins, and the unpadded `feImage` dimensions. Check clipping ancestors separately. | Capsule shape and map origin. A larger border radius cannot repair a clipped filter. |
| “It stays up too long.” | Distinguish a pause **before** descent from a slow descent. Compare click and drag separately. Change only the affected hold for a pause; change the return transition for slow movement. | Travel, damping, and the other gesture's hold. The 260 ms click hold overlaps the 380 ms slide; do not add them. |
| “It needs more jelly.” | Compare a slow drag, a flick, and a stop while held. Adjust deformation multipliers for peak shape, input gain for sensitivity, damping for settling, or stiffness for oscillation speed. Recheck reversal and clipping after each change. | Logical travel, preview threshold, and button geometry. Reducing damping is not a substitute for a larger vertical rebound. |
| “The light jumps” or “I see a blue ring.” | For light, inspect the last `--glint` coordinate and capture hit-test. For a ring, compare pointer release with keyboard focus before changing the rim. | Permanent edge reflections and visible keyboard focus. Never disable outlines globally. |

**Two rejected revisions worth remembering:** raising light/dark tint alpha from `0.18/0.30` to `0.24/0.39` was reverted in favor of optical adjustments. Cutting the click hold to 140 ms, removing the drag hold, and shortening both returns made the control feel rushed. These are examples of changing too many things at once, not new presets.

## Extension rules

The following are design recommendations for new controls, not claims that `LiquidGlassDock` already supports them.

1. **Choose the interaction before the material.** For two peer destinations, reuse the dock behavior. For an on/off setting, keep the project's `Switch` and its keyboard semantics. A continuous slider needs value, range, step, and commit rules, not tab semantics. A decorative lens must never trigger a business action.
2. **Identify the reusable parts.** Separate the host's state and accessible controls from its layout, optical surface, and gesture response. Reuse only the parts that apply. A static glass surface does not need drag physics. Extract shared code when a second real use demonstrates the same contract; avoid copying the entire access page or creating a speculative framework.
3. **Define the geometry explicitly.** For `N` equal tabs, use `slot = innerWidth / N`, `travel = (N - 1) × slot`, and the nearest slot to the clamped **slider origin**, preserving the grab offset. For unequal tabs, use measured untransformed centers and their midpoints. Update preview, release, keyboard navigation, labels, and focus together. Keep the click impulse independent of the number of slots crossed.
4. **Match the map to the shape.** A circle is the zero-length spine case. A vertical capsule needs a vertical spine and the correct X/Y displacement channels. A rounded rectangle with a flatter corner profile needs normals from its own boundary. Do not resize a capsule texture until it merely fits the bounds. Inspect the corners over a moving divider.
5. **Revalidate in the destination.** Measure the smallest supported container, longest localized labels, raised footprint, and scroll clearance. For paired controls choose one shared size that fits the tighter side. Start from the known timing, then check the perceived speed over the new travel distance. Do not scale durations by the width ratio automatically.

For review, describe **what was inherited, what changed, and why**. A useful example: “The new control has three equal destinations, so preview uses measured slot midpoints. The selected label remains the accent, the lens stays clear, and a drag still commits only on release.”

## Acceptance criteria

Run `npm run typecheck` and the local `vite build` after substantial UI changes. Do not start the dev server automatically. Ask the developer to verify the following in the desktop app. Treat these as pass/fail checks for the reference dock; for another control, adapt the action and geometry checks to its semantics.

| Exercise | Pass condition |
| --- | --- |
| Open at 1180 × 760, then enlarge. Compare both locales, empty and long lists, and long plugin metadata. | At rest both docks measure 184 × 56 CSS px and share a baseline. Each is centered in its own panel. At scroll end the last row clears the resting dock by at least 16 px. No label or raised lens is clipped. |
| Scroll the same high-contrast row under both caps and rails in light and dark themes. Check 100%, 125%, and 150% display scaling. | The bend follows the capsule continuously. No straight cutoff, crisp duplicate, or blur over the dock's own resting labels. The moving background is still perceptible. |
| Click the other tab, then immediately drag again. | A click changes pages once and visibly lifts the lens. A new drag takes control immediately; no stale timer drops the lens mid-gesture. |
| Drag slowly across the midpoint, cross back, then release. Repeat and release on the far side. | Preview follows the nearer target. The first drag commits no change; the second switches once on release. The other dock keeps its selection. No permission action fires. |
| Flick, reverse, then stop while holding. Release outside. Repeat with Escape, lost capture, and window blur. | The lens trails, briefly rises vertically, and settles while still held. Outside release uses the final clamped position. Cancellation restores the original selection. No stuck lift or continuing idle bounce. |
| Enter near the right cap, release inside, then exit there. Repeat while captured. | No idle hot spot. Light stays on inside release and fades at the last position on exit without jumping left. The rim stays visible. |
| Use Tab, arrows, Home/End, wheel over each dock, and reduced motion. Also check a host without SVG backdrop support. | Keyboard focus remains visible; pointer selection leaves no ring. Only the intended list scrolls. Reduced motion removes spring and lift. Without SVG, labels, selection, and input remain usable. |

Record the host, theme, scale, gesture, and result for visual review. Mark unobserved checks **not verified**, not passed. A compilation result cannot establish the look of refraction, and a screenshot cannot establish the timing of a rebound. Ask for a short recording or direct gesture feedback when timing is the open question.
