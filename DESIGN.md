# Launcher Design System

## 1. Product direction

The launcher is a compact Windows utility, not a marketing surface. Preserve its quiet dark-blue atmosphere: an ink-blue canvas, one cool-blue accent, restrained gradients, and a single elevated Settings surface. Settings prioritizes safe, explicit maintenance actions and keeps the primary Play path visually dominant.

The interface serves keyboard and mouse users managing a local modpack. Critical tasks are: detect/download, launch, inspect the two relevant folders, configure agent/RAM, apply optimizations or automatically restore through Delete Everything, and deliberately remove generated data.

## 2. Foundations

### Palette

CSS custom properties are the implementation source of truth. Their canonical values are:

| Token | Value | Use |
| --- | --- | --- |
| `--color-canvas` | `#181c24` | Window canvas, console, path fields |
| `--color-surface` | `#23293a` | Controls and panel foundation |
| `--color-surface-raised` | `#2a3142` | Hover, disabled, gradient edge |
| `--color-border` | `#3a4660` | Raised panel outline |
| `--color-accent` | `#7faaff` | Titles, links, standard actions |
| `--color-accent-strong` | `#4e7fff` | Primary gradient endpoint |
| `--color-text` | `#e3e6ed` | Primary text |
| `--color-text-strong` | `#ffffff` | Read-only path text and high-emphasis dark-surface text |
| `--color-primary-text` | `#0c1424` | Readable foreground for the primary blue gradient, including compact primary actions |
| `--color-text-muted` | `#b6c2e0` | Explanations and metadata |
| `--color-text-disabled` | `#888888` | Disabled primary label |
| `--color-danger` | `#ff7f8f` | Destructive actions and warning copy |
| `--color-danger-surface` | `#3b2530` | Destructive action surface |
| `--color-focus` | `#a9c6ff` | Keyboard focus ring |
| `--shadow-ink-25` | `#00000044` | Subtle control shadow |
| `--shadow-ink-40` | `#00000066` | Raised control shadow |
| `--shadow-ink-50` | `#00000088` | Text/drop shadow |
| `--shadow-ink-70` | `#000000bb` | Panel depth |
| `--color-accent-translucent` | `#7faaff44` | Accent rim/glow |

### Typography

- `--font-sans`: Segoe UI with Arial and sans-serif fallbacks.
- `--font-mono`: Cascadia Mono, Consolas, monospace for paths and logs.
- `--text-xs` 12px, `--text-sm` 14px, `--text-md` 15px, `--text-lg` 20px, `--text-title` 28px.
- `--line-height-body` and `--line-height-console` are 1.5; `--line-height-section` is 1.4. Labels use `--weight-label` 600; the title uses `--weight-title` 700.

### Spacing and layout

All component spacing references this scale: `--space-0` 0, `--space-1` 2px, `--space-2` 4px, `--space-3` 6px, `--space-4` 8px, `--space-5` 10px, `--space-6` 12px, `--space-7` 16px, `--space-8` 18px, `--space-9` 20px, `--space-10` 24px, `--space-11` 28px, `--space-12` 32px, `--space-13` 36px, and `--space-14` 48px.

The primary panel remains centered and at most 420px wide. Settings is a fixed, scroll-safe raised panel at most 460px wide and 90vw/80vh. At narrow widths it maintains a 12px viewport inset. Path rows stack when their content cannot fit without clipping; the read-only input retains the full value and exposes it through its native title tooltip.

Control/layout size tokens are `--control-compact-height` 32px, `--control-main-height` 48px, `--control-touch-height` 44px for checkbox-label/select targets, `--button-primary-width` 180px, `--panel-main-width` 420px, `--panel-settings-width` 460px, `--panel-settings-offset` 64px, `--panel-settings-padding` 20px, `--panel-settings-header-offset` the negative of that padding, `--console-height` 132px, and `--toggle-size` 32px. `--viewport-width`/`--viewport-height` are 100vw/100vh; the settings limits are `--panel-viewport-width` 90vw and `--panel-viewport-height` 80vh. The narrow-layout token is `--breakpoint-narrow` 520px; the media query repeats that literal because CSS custom properties cannot be used in media conditions. Border tokens are `--border-thin` 1px, `--border-control` 1.5px, and `--border-panel` 2px. `--hero-settings-reflow-shift` is -128px and `--breakpoint-settings-reflow-end` is 1404px; both document the desktop-open clearance exception for the fixed panel's geometry.

Settings is the single scroll owner. Its header stays sticky with `--layer-panel-header`; it uses `--panel-settings-header-offset` to pull its opaque surface to the panel's outer top edge and matching `--panel-settings-padding` to preserve the initial header content position without clipping. `scrollbar-gutter: stable` reserves a visible track. The visible scrollbar uses `--scrollbar-width` 8px, `--scrollbar-track` canvas, and `--scrollbar-thumb` the strong accent; Firefox uses its documented `thin` keyword because custom properties are not valid for `scrollbar-width`. At or below `--breakpoint-settings-overlap` 1200px, the settings-open shell hides the background main panel with `--opacity-settings-background` 0 and removes its pointer interaction, preventing the fixed surface from obscuring the title/message. The media query repeats 1200px for the same custom-property limitation. Above that breakpoint and through `--breakpoint-settings-reflow-end` 1404px, the settings-open class shifts the hero by `--hero-settings-reflow-shift` so the title/message remain visible beside the fixed panel; this is a documented media-query exception, not a change to the centered closed state. Above 1404px the panel no longer intersects the centered hero, so the hero remains centered without the shift.

### Shape and depth

- Radius scale: 5px field, 6px compact control, 7px utility control, 10px primary action, 12px section, 16px panel.
- Settings uses a surface-to-raised-surface gradient, 2px border, deep shadow, translucent accent rim, and drop shadow.
- Sections use a subtle surface fill mixed with the canvas at `--surface-tint-mix` 42% and one-pixel border. Controls use a small ink shadow; primary Play alone receives the accent glow.

## 3. States and motion

- Hover brightens standard controls with `--brightness-hover` 1.12 or raises their surface color; destructive controls strengthen their danger surface. Active/visible controls return to `--opacity-full` 1.
- Focus-visible always receives a 2px `--color-focus` outline with a 2px offset.
- Active controls translate by 1px vertically. Transitions are 200ms and limited to color, background, opacity, filter, and transform.
- `--motion-fast` is 200ms and `--motion-none` is 0ms for reduced-motion overrides.
- Disabled controls use `--opacity-disabled` 0.58 and a not-allowed cursor. The settings toggle uses `--opacity-toggle-idle` 0.6 until hovered or active. The entire native-action group is disabled while any settings save, launch, refresh, optimization, or cleaning operation is active, and while a PZ session is playing.
- Busy labels identify the operation (`Applying…`, `Saving settings…`, `Deleting…`) and status text uses `aria-live="polite"`.
- `prefers-reduced-motion: reduce` removes transitions and active transforms.
- Success is only rendered after the native promise resolves. Failure remains visible in the existing Console log and never presents optimistic counts.

## 4. Accessibility constraints

- Every icon-only button has an accessible name; decorative SVGs are hidden from assistive technology.
- Native buttons preserve keyboard activation. No clickable `div` elements.
- Read-only paths use labeled readonly inputs and an adjacent Open button whose accessible name includes the folder label.
- Destructive actions invoke their existing IPC command immediately; that native command owns the single Tauri confirmation dialog. Cancel or confirmation failure performs no filesystem mutation, is surfaced to Console, and releases the operation lock.
- Color never carries state alone: action labels, busy text, status/count text, and console summaries provide redundant meaning.
- Text and interactive colors target WCAG AA contrast on their documented surfaces. Focus is never removed.
- Settings has a semantic heading hierarchy and labelled sections. The Settings toggle preserves `aria-pressed` and exposes the `aria-expanded`/`aria-controls="settings-panel"` disclosure contract. Opening it focuses Close Settings; closing restores focus to the settings toggle. Console output is a named log region.
- Narrow layout must not horizontally scroll; long paths truncate visually while remaining selectable and available through the input value.

## 5. Reusable primitives

- `ActionButton`: variants `primary`, `secondary`, and `danger`; sizes `main` and `compact`; states default, hover, focus-visible, active, busy, and disabled. `busy` sets `aria-busy="true"` and disables the native button while preserving the visible busy label. Real Play, Refresh, optimization, restore, and cleaning operations pass this state through the shared primitive.
- `SettingsPanel`: labelled elevated container with heading, sticky close header, deterministic focus handoff/restoration, visible scrollbar affordance, scroll ownership, optional development showcase, and the stable `settings-panel` disclosure region id controlled by the Settings toggle.
- `SettingsSection`: titled grouped region with optional description/status and consistent action layout.
- `PathRow`: read-only labelled path input plus an explicitly named Open action; empty paths disable Open.
- `PrimitiveShowcase`: development-only harness rendering primary/main, secondary/compact, danger/compact, disabled, and accessible busy states. It is gated by `import.meta.env.DEV` and adds no production bundle dependency.

## 6. Settings content contract

Settings displays exactly two path rows in this order: Data Folder and Game Folder. Steam Root and Workshop Parent remain internal detection details and are not rendered. The internal Workshop path continues to drive Play and all maintenance IPC payloads.

Launch options contains a native checkbox labelled exactly `Enable zbNative agent`, default off. Optimization contains a required native select labelled `RAM allocation`, a disabled placeholder (not Automatic), numeric archive-derived GB choices, Apply Optimization, Refresh, and the latest status/counts. Controls use existing surface, border, field-radius, spacing, disabled-opacity, and focus tokens. Empty/stale allocation disables Apply. Settings are controlled by confirmed native responses; failed saves keep the prior value, log the error, and release the shared operation lock. Cleaning shows Delete Data and Delete Everything; Delete Everything automatically restores Optimization-owned vanilla files after clearing the Data Folder. Both Cleaning actions are confirmed inside their native command boundary. Status refreshes after optimization apply and cleaning resolve successfully; destination drift is shown explicitly without changing the native safety contract; all operation summaries append to Console.

The IPC contract uses `get_optimization_status` returning `{ state: "not_applied" | "applied" | "source_changed" | "destination_changed", files, destination_root, available_allocations }` and `delete_data` / `delete_everything` returning `{ removed }`. The internal `restore_optimizations` rollback boundary remains registered for compatibility, but Delete Everything is the only user-facing restore flow. Safety commands receive `{ workshopPath }` from the internal detected Workshop path. Preferences use `get_launcher_settings({ workshopPath })` and `set_launcher_settings({ workshopPath, useAgent, allocationGb })`, returning `{ useAgent, allocationGb }`. Play/Apply payloads remain unchanged. Preferences live in Tauri app config `launcher-settings.json`, keyed per Workshop, outside Data. Backup and manifest/owner state remain in `<workshop>\\mods\\13thPandemic\\Launcher`, outside Data. Both cleaning actions preserve the top-level Launcher.xml outside Data; old nested copies inside Data/Workshop are still deleted. Show the expected archive path in wrapping, selectable text and native status errors inline as well as in Console. There is no separate Restore control.

## 7. Development tooling

`DevelopmentTools` is conditionally mounted with `import.meta.env.DEV` and renders the package-free `PrimitiveShowcase`. On development mount it attempts cached, variable-based dynamic imports for `react-grab` and `react-scan` using `/* @vite-ignore */`; unavailable modules are caught and logged at debug level, so they never affect app startup. `react-scan` is enabled through its `scan({ enabled: true })` export when present; `react-grab` is loaded for its side effect or uses an optional `installReactDevTools()` export. The adapter is typed through `src/vite-env.d.ts`, has no static imports, and is absent from the production bundle.

## 8. Accepted debt and handoff

- Release gates include real-browser layout and keyboard checks at 375/768/1280px and native Windows dialog/launcher smoke checks. Record actual evidence and limitations; never claim those checks from jsdom alone.
- System fonts preserve the launcher’s established Windows character and avoid adding font/package assets.
- The panel is not a modal and does not trap focus; it is a persistent utility popover. Close remains first-class and keyboard accessible.
- Native result schemas and Tauri command registration are part of the integrated safety change; this frontend consumes the exact `{ workshopPath }` contracts, while native safety remains covered by the backend tests.
- React Grab and React Scan remain optional to avoid unnecessary production dependencies. The guarded adapter is safe with or without those packages; React Doctor remains a static/CLI concern and is not dynamically loaded into the launcher runtime.
- React Doctor's SettingsPanel control-flow-complexity warning is accepted maintenance debt; it does not waive behavior, accessibility, or release checks. Missing optional archives disable Apply only; saving agent settings and ordinary Play remain available. Failed preference saves must announce failure, not "Settings saved".

## 9. Validation and review

Run `bun run lint`, `bun x vitest run`, `bun run build`, `cargo fmt --all --manifest-path src-tauri/Cargo.toml -- --check`, `cargo test --manifest-path src-tauri/Cargo.toml`, `cargo check --manifest-path src-tauri/Cargo.toml`, and `bun run tauri build`. Filesystem tests use temporary fixtures. Four independent reviewers cover native safety, frontend integration/accessibility, requirements/tests/docs, and release readiness; reconcile findings before publishing and rebuild artifacts when source changes.
