# Meta-Harness UI & Frontend Design Guidelines

This document is the canonical frontend design specification for Meta-Harness (`web/`). Every UI addition, layout edit, or visual fix must follow these rules and complete the [mandatory UI change checklist](#10-mandatory-ui-change-checklist) before handoff.

Rules are grounded in the actual CSS tokens (`web/src/index.css`, `web/src/platform-corners.css`), shared primitives (`web/src/components/common/`), and modal shells (`web/src/components/modals/`). Proposed primitives that do not yet exist in the codebase are explicitly marked **(to add)**.

---

## 1. Design tokens

### Color tokens and themes

Use semantic Tailwind theme utilities (`bg-panel`, `text-ink`, `border-line`, etc.) backed by `--mh-*` CSS custom properties in `web/src/index.css`. Never hardcode raw hex/RGB colors or Tailwind palette classes (`bg-slate-900`, `text-white`, `text-gray-400`) in components.

| Token (`@theme` utility) | CSS variable | Obsidian Studio (`obsidian`) | Tokyo Night (`tokyo-night`) | Catppuccin Mocha (`catppuccin`) | Paper Daylight (`daylight`) | Role |
| --- | --- | --- | --- | --- | --- | --- |
| `bg-app` | `--mh-app` | `#191817` | `#161722` | `#181825` | `#faf9f5` | Page canvas, Settings detail backdrop |
| `bg-panel` | `--mh-panel` | `#201f1d` | `#1a1b26` | `#1e1e2e` | `#f4f2ec` | App chrome, workspace header, sidebar, dialogs, menus, status strip |
| `bg-elevated` | `--mh-elevated` | `#282724` | `#222639` | `#28283c` | `#ffffff` | Cards, composer, secondary buttons, active tabs, floating menus |
| `bg-hover` | `--mh-hover` | `#302e2b` | `#292e42` | `#313244` | `#ece9e1` | Pointer hover surface for rows and buttons |
| `bg-inset` | `--mh-inset` | `#141312` | `#12131c` | `#11111b` | `#f0eee7` | Form inputs, code blocks, Monaco/diff editors, terminal bg |
| `border-line` | `--mh-line` | `rgba(244,240,232,0.08)` | `rgba(122,162,247,0.09)` | `rgba(180,190,254,0.09)` | `rgba(31,29,25,0.09)` | Whisper-thin structural hairlines and row dividers |
| `border-line-strong` | `--mh-line-strong` | `rgba(244,240,232,0.16)` | `rgba(122,162,247,0.18)` | `rgba(203,166,247,0.18)` | `rgba(31,29,25,0.18)` | Dialog/popover rings, hovered input borders, switch track off |
| `text-ink` | `--mh-ink` | `#eeece7` | `#c8d3f5` | `#cdd6f4` | `#1f1e1b` | Primary text, headings, enabled button labels |
| `text-ink-soft` | `--mh-ink-soft` | `#b8b3aa` | `#9aa5ce` | `#a6adc8` | `#54514a` | Secondary text, ghost button labels, unselected nav |
| `text-ink-muted` | `--mh-ink-muted` | `#a39d94` | `#929dc5` | `#a1a7bd` | `#676258` | Descriptions, metadata, timestamps, placeholders |
| `bg-brand` / `text-on-brand` | `--mh-brand` / `--mh-on-brand` | `#d97757` / `#140e09` | `#7aa2f7` / `#0b1220` | `#cba6f7` / `#171121` | `#c6613f` / `#160b05` | Primary CTA fill and foreground (never hardcode `text-white`) |
| `bg-brand-hover` | `--mh-brand-hover` | `#e68a6b` | `#608df0` | `#b48ef0` | `#d37150` | Primary CTA hover fill |
| `bg-brand-soft` / `text-brand-ink` | `--mh-brand-soft` / `--mh-brand-ink` | `rgba(217,119,87,0.14)` / `#eba085` | `rgba(122,162,247,0.16)` / `#9eceff` | `rgba(203,166,247,0.16)` / `#dec2ff` | `rgba(198,97,63,0.10)` / `#963f22` | Selected nav, active toggles, links, focus ring |
| `text-pos` / `bg-pos-soft` | `--mh-pos` / `--mh-pos-soft` | `#62c996` / `13%` | `#9ece6a` / `14%` | `#a6e3a1` / `14%` | `#036649` / `10%` | Available status, healthy quota, additions |
| `text-warn` / `bg-warn-soft` | `--mh-warn` / `--mh-warn-soft` | `#e9b949` / `14%` | `#e0af68` / `15%` | `#f9e2af` / `15%` | `#873908` / `12%` | Warnings, pending approvals, medium quota |
| `text-neg` / `bg-neg-soft` / `text-on-neg` | `--mh-neg` / `--mh-neg-soft` / `--mh-on-neg` | `#f58989` / `14%` / `#19090d` | `#ff899d` / `14%` / `#19090d` | `#ff9ab4` / `15%` / `#19090d` | `#ab2323` / `10%` / `#ffffff` | Errors, destructive actions, low quota |
| `text-skill` / `bg-skill-soft` | `--mh-skill` / `--mh-skill-soft` | `#84c9ed` / `14%` | `#7dcfff` / `15%` | `#89dceb` / `15%` | `#075983` / `11%` | Informational badges, active work pulse, `/skill` chips |

**Contrast minimums (enforced automatically by `web/src/themeContrast.test.ts` across all four themes):**
- **Text:** `≥ 4.5:1` against its actual rendered background (`bg-app`, `bg-panel`, `bg-elevated`, `bg-hover`, `bg-inset`, or `*-soft` tinted surface).
- **Icons, focus rings, and interactive borders:** `≥ 3:1`.
- **Embedded editors and terminals:** Monaco (`web/src/components/modals/preview/monacoTheme.ts`) and xterm (`WebShellPane.tsx`) register custom themes from `--mh-*` tokens so code editors, diff views, and shells match the active app palette seamlessly instead of showing stock VS Code `#1e1e1e`.
- **Do:** Use `text-on-brand` on `bg-brand` and `text-on-neg` on `bg-neg` (every theme defines its own AA-verified foreground token).
- **Don't:** Use `text-white` on `bg-brand` or `bg-neg`, or `text-ink-muted` on an enabled `secondary` button.

### Type scale and fonts

Only five type steps exist in `web/src/index.css` `@theme`:

| Utility | Size / Line-height | Weight | Exact role |
| --- | --- | --- | --- |
| `text-2xs` | `10px / 14px` | `font-medium` | Compact badges (`Badge` `size="sm"`), inline header counters |
| `text-xs` | `12px / 16px` | `font-normal` / `font-medium` | Descriptions, metadata, timestamps, `sm` buttons, inputs, settings-nav group labels |
| `text-sm` | `13px / 18px` | `font-normal` / `font-medium` | Body copy, `SettingRow` labels, `Button` (`md`/`lg`), menu items, card sub-titles |
| `text-base` | `15px / 22px` | `font-semibold` | Settings page titles (`h2`), card headings (`.settings-heading` `h3`), mobile chat prose |
| `text-lg` | `18px / 24px` | `font-semibold` | `ModalDialog` and `ConfirmDialog` titles (`h2`), prominent summary totals |

- **Interface typography** uses bundled Plus Jakarta Sans Variable for controls and conversations. Keep JetBrains Mono Variable for code blocks, inline code, Monaco and terminal output.
- **Code ligatures:** Off by default (`:root:not([data-code-ligatures="on"])` sets `font-variant-ligatures: none`), toggled via **Appearance > Code ligatures**. The terminal never uses ligatures.
- **Do:** Stick strictly to the five named utilities (`text-2xs`, `text-xs`, `text-sm`, `text-base`, `text-lg`).
- **Don't:** Use arbitrary sizes (`text-[10.5px]`, `text-[11px]`), or inflate `.setting-label` on mobile up to `text-base` where it matches card headings (`h3.settings-heading`).

### Spacing grid

All spacing sits on the **4px grid** (`gap-1` = 4px, `gap-2` = 8px, `gap-3` = 12px, `p-4` = 16px, `space-y-6` = 24px):
- **Cards:** `.settings-card` uses `p-3 sm:p-4` (12px under 640px, 16px desktop). Nested wells (`.settings-inset`) use `p-3`.
- **Vertical stacks:** `space-y-4` or `space-y-6` between cards/sections; `space-y-3` between rows in a card; `space-y-2` inside tightly related groups.
- **Inline controls:** `gap-2` between sibling buttons (`flex flex-wrap items-center gap-2`); `gap-3` between a `SettingRow` label block and its control.

### Corner tokens

Corners adapt automatically to the host OS via `data-platform` (`appearancePlatform` in `web/src/components/common/platformAppearance.ts` + `web/src/platform-corners.css`):

| Role | CSS variable | Tailwind utility | Default | Windows | macOS | Linux | iOS | Android |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Detail / badge | `--corner-detail` | `rounded-xs` / `rounded-sm` | `4px` | `4px` | `4px` | `4px` | `4px` | `4px` |
| Control / button / input | `--corner-control` | `rounded-control` (`rounded-md`) | `6px` | `4px` | `6px` | `6px` | `8px` | `8px` |
| Card / composer / code | `--corner-card` | `rounded-card` (`rounded-lg`), `rounded-code`, `rounded-message` | `10px` | `8px` | `10px` | `12px` | `12px` | `12px` |
| Menu / popover | `--corner-menu` | `rounded-menu` (`rounded-xl`) | `12px` | `8px` | `12px` | `12px` | `14px` | `16px` |
| Dialog | `--corner-dialog` | `rounded-2xl` (via `.mh-modal`) | `12px` | `8px` | `16px` | `18px` | `32px` | `28px` |
| Mobile sheet | `--corner-sheet` | `--dialog-radius` on `.mh-modal` | `12px` | `8px` | `16px` | `18px` | `28px` | `28px` |

- **Do:** Use semantic radius utilities (`rounded-control`, `rounded-card`, `rounded-menu`, `rounded-sm`, or `.settings-card` / `ModalDialog`). Use `rounded-full` only for avatars, status dots, switches, and progress tracks.
- **Don't:** Use arbitrary `rounded-[14px]` or mix `rounded-xl` on a card next to `rounded-md` cards.

### Elevation, borders, and focus rings

- **Surface stack (bottom to top):** `bg-app` (canvas) → `bg-panel` (chrome, sidebar, headers, dialogs) → `bg-elevated` (composer, cards, floating menus, secondary buttons) → `bg-inset` (recessed inputs, Monaco editors, terminals).
- **Tonal separation over border soup:** Prefer subtle tonal surface contrast and whitespace over outlining every button, pill, and row. Use whisper-thin `border-line` (`8%–9%` opacity) for structural hairlines and row dividers; reserve `ring-1 ring-line-strong` / `border-line-strong` for floating layers (`ContextMenu`, `Select` listbox, `ModalDialog`) and focused inputs.
- **Shadows and backdrops:** Keep workspace controls flat (`shadow-2xs` on elevated pills/tabs). Reserve layered shadows (`shadow-lg`, `0 20px 64px`) and subtle backdrop dimming (`rgb(0 0 0 / 42%)` + `blur(3px)`) for floating menus and modals.
- **Focus rings:** Show keyboard focus only via `:focus-visible` (`outline: 2px solid var(--mh-brand-ink)`). Never show a focus ring after a mouse click or programmatic open; `ContextMenu` focuses its first item only on keyboard open (`event.detail === 0`) while still supporting document-level `Escape` and `ArrowDown`/`ArrowUp` when opened by pointer. `ModalDialog` restores focus cleanly to the opener element on close.

---

## 2. Layout anatomy

### App shell

Shell layout in `web/src/App.tsx`:

```text
.app-frame (bg-app, viewport-tracked --workspace-top / --workspace-height)
├── DesktopTitleBar (Electron only; sets --dialog-chrome-height: 36px)
├── Startup / WebSocket status banner (conditional)
├── Flex row (relative isolate)
│   ├── Sidebar (docked ≥1024px; slide-over drawer <1024px with backdrop)
│   └── #workspace-main (WorkspaceTabs)
│       ├── <header class="workspace-header"> (bg-panel, border-b border-line)
│       └── Active tab body (ChatPane / Diff / Sketchboard / Shell / File / Split)
├── InputContextMenu, NotificationViewport, ConfirmDialogViewport
```

### Sidebar

Navigation, Explorer, Source Control, and workspace menu in `web/src/components/sidebar/Sidebar.tsx`, `FileTreePane.tsx`, `SourceControlPane.tsx`, `AttentionSync.tsx`, and `WorkspaceMenu.tsx`:

- **Docked (`≥1024px`):** Fixed width column with `border-r border-line bg-panel`, collapsible via `Ctrl+B`.
- **Drawer (`<1024px`):** Slide-over overlay (`width: min(82vw, 310px)`). Opening Settings or any modal from the drawer **closes the drawer first** (`App.tsx` `drawerVisible`).
- The brand header has no bottom divider. Keep the project picker and Open project folder action in one row. Put desktop Clone and SSH actions inside the picker.
- Use a recessed three-way control for Chats, Files, and Git. The active segment uses `bg-elevated` with a small shadow. Git shows a count when changes exist.
  - Place the full-width New chat action and Import icon above the recessed Filter chats field. Show Attention when a chat needs action. Each Attention row states its reason and has one trailing action: Snooze for open requests, Dismiss for a failed check or interrupted Git work.
  - **Files (Explorer):** Compact `h-7` rows with subtle Git status letters (`M`/`A`/`D`/`U`) and inline hover actions (New file, New folder, Rename, Delete); clicking any writable text/code file opens it directly in an editable Monaco tab.
  - **Git (Source Control):** Branch/sync header (`branch → base`, ahead/behind, Pull/Push/Update base/Refresh), inline commit form when uncommitted edits exist, changed-files list with hover Open File and per-file Discard actions, and an `Apply to <branch>` + `Saved versions` footer.
- Keep session names left aligned. Use a single `bg-hover text-ink font-medium` highlight for the active row. Show icons for pinned chats and right-side activity or attention indicators.

### Chat, composer, and workspace editors

Message timeline, composer, and VS Code-like editors in `web/src/components/chat/` and `web/src/components/modals/`:

- **New chat.** Keep the workspace mode next to the project selector and mirror it in Session settings. Offer shared folders for local Git projects and Git-enabled Quick Sessions. Explain that edits go straight to disk and lock the choice once the session exists.
- **Interactive questions.** If a choice field permits custom text, include Other… and focus the text input on selection. Preserve both the selection and the typed answer through chat navigation.
- **Harness badges.** Use the harness brand colors on a neutral circular surface. Use a two-character monogram for unknown adapters.
- **Editorial chat stream (`ChatPane.tsx`, `MessageRow.tsx`, `TurnActivityTimeline.tsx`, `requestProgress.ts`):**
  - Virtualized via `@tanstack/react-virtual`. Message prose (`.chat-prose`) always allows native text selection (`user-select: text`). Attach `.touch-context-row` only to non-text chrome (avatars, message headers), never to prose.
  - **Reading column.** Keep user prompts right-aligned inside the 48rem column. Use a brand-tinted bubble capped at 88% on phones and 78% on larger screens, with actions and the timestamp aligned beneath it. Keep replies unboxed. Center the avatar beside one shared text baseline for the handle, role, model and time.
  - **Calm multi-agent flow:** Routine coordination (peer handoffs, answered consults, routine `Auto-merged` and `Post-merge check passed` notices, intermediate non-final narration) folds by default into quiet expandable trace rows while keeping final replies, errors, warnings, permissions, and user questions front-and-center. While agents run concurrently, a compact live status strip above the composer shows active agents with click-to-peek/jump without yanking reading scroll.
  - **Unread boundary:** A quiet inline hairline `New` separator (`useUnreadBoundary.ts`) replaces the legacy `Since you were away` modal.
- **Message action bar:** On touch devices, show the `Copy / Reply / Fork` action row only on a turn's final reply; intermediate progress segments stay clean and expose actions via `…`.
- **Permission card and model menu:** Permission cards use the heading `Permission required · @<handle>` with a sans kind `Badge`. Model pickers put `Default · <resolved model>` as the first row.
- **Composer (`Composer.tsx`, `MentionEditor.tsx`):** Grounded floating `bg-elevated` card with quiet borderless ghost controls:
  - Left (`.composer-routing`): recipient model/effort trigger (`composer-model-trigger`), approval mode trigger (`composer-permission`).
  - Right (`.composer-actions`): context usage meter with all members listed together, attachment, secondary Stop and primary Send. Mobile uses 34px circular visuals inside 44px touch targets. Align the message text with the model name and balance the visible space around the circles.
  - **Do not** add task-mode selectors (`Build / Ask / Plan / Review`), `Guidance`, or `Workflow` triggers to the composer.
- **Direct VS Code-like File & Diff editors (`FilePreviewModal.tsx`, `DiffReviewModal.tsx`, `FileDiffPanel.tsx`, `CodePreview.tsx`, `MonacoDiffPreview.tsx`):**
  - Open writable text/code files directly in editable Monaco (no separate `Edit` gate), preserving Monaco models/undo/cursor across edits and Markdown/HTML `Preview` toggles, with `Cmd/Ctrl+S` save.
  - Render Diff Review with a **single slim `h-10` toolbar** (file picker, Side-by-side/Inline, Ignore whitespace, Prev/Next change, Open file, Discard file, `Apply to <branch> ▾`, folded into `More diff actions` on narrow viewports) and ETag-guarded inline editing on the modified side when live workspace content matches the review.
- **Text input hygiene (`web/src/components/common/textInput.ts`):**
  - Spread `technicalInput` (`spellCheck={false}`, `autoCapitalize="off"`, `autoCorrect="off"`, `writingsuggestions="false"`, Grammarly opt-out attributes) onto every technical field: paths, URLs, handles, slugs, commands, JSON, `SKILL.md`, Mermaid source, and job code instructions.
  - Spread `writingAssistantOptOut` onto `MentionEditor`. Spellcheck in composer prose is off by default and opt-in via **Appearance > Composer > Check spelling in messages**; mention pills, slash chips, and inline code always keep `spellCheck={false}`. In Electron, expose `dictionarySuggestions` and **Add to dictionary** in the context menu while the setting is on.

### Settings shell

Settings modal and navigation in `web/src/components/modals/SettingsDialog.tsx` and `SettingsNavigation.tsx`:

- **Desktop (`≥640px`):** Two-column `ModalDialog` (`max-w-4xl`, height `min(88dvh, 920px)`). Left `SettingsNavigation` (`sm:w-52`, grouped into **Chats and agents**, **Integrations**, **Application** with `.settings-group-label`). Right `.settings-detail` scrolls independently.
- **Mobile (`<640px`):** Full-height sheet (`presentation="mobile-full-height"`). Starts on the full-width section list; tapping a section transitions to detail view with a back `IconButton` (`ArrowLeft`) in the top bar that restores focus to the selected section row on return.

### Single page title rule

**Every surface renders its page title exactly once.**

- **Mobile Settings detail:** The top strip of `SettingsDialog` already renders `<h2 className="sm:hidden">{settingsSectionLabel(section)}</h2>`. The detail pane body **must not** render a second `Skills`, `Personas`, `Jobs`, or section title.
- **Desktop Settings detail:** The shell `<header>` renders the section title (`text-base font-semibold`) once at the top of `.settings-detail`.
- **Where `?` (`HelpBubble`) and page actions belong:** Place the section's `HelpBubble` beside the single desktop heading (or at the start of a compact page toolbar row on mobile when no duplicate title is shown), and right-align page-level actions (`Refresh`, `Add skill ▾`, `New persona`, `New job`) in that same header/toolbar row.
- **Do:** Audit `SettingsDialog.tsx` and every child section component together whenever changing section headers.
- **Don't:** Render an unconditional `<h2>Skills</h2>` or `<h2>Personas</h2>` inside a detail component that is already titled by the mobile sheet top bar.

### Dialogs and sheets

Use `ModalDialog` (`web/src/components/modals/ModalDialog.tsx`, native top-layer `<dialog>`) with an explicit `presentation` prop:

| `presentation` | Desktop (`≥640px`) | Mobile (`<640px`) | Use for |
| --- | --- | --- | --- |
| `"centered"` (default) | Centered modal (`--corner-dialog`) | Centered modal with safe-area margins | `ConfirmDialog`, compact forms (Add skill from Git, Create skill), `KeyboardShortcutsModal` |
| `"mobile-sheet"` | Centered modal | Bottom sheet (`--corner-sheet` top corners, flush bottom with safe-area padding) | Pickers, `JobEditor`, medium forms |
| `"ios-sheet"` | Centered modal | Bottom sheet on iOS, centered elsewhere | Platform-adaptive sheets |
| `"mobile-full-height"` | Centered modal (`max-w-4xl`) | Full-viewport opaque `bg-panel` sheet (`100%` width, `--workspace-height`, all four safe-area insets) | `SettingsDialog`, `DiffReviewModal`, `MemoryModal`, `FolderPickerModal`, `ImportSessionModal` |
| `"responsive-panel"` | Right-aligned side panel (`margin-inline-end: 0`) | Bottom sheet | Inspector/drawer panels |

Standard dialog anatomy:
- **Header:** `h2` (`text-lg font-semibold text-ink`) + close `IconButton` (`icon={X}`, `label="Close …"`).
- **Body:** `p-4 space-y-4` (scrollable `min-h-0 flex-1 overflow-y-auto` when tall).
- **Footer:** Right-aligned `.dialog-actions` (`flex flex-wrap items-center justify-end gap-2`) with `[Cancel (secondary)] [Primary or Danger]`.
- **Keyboard:** `Enter` submits forms; `Escape` closes (when `dismissible`); focus the first interactive field (or `Cancel` on destructive confirms) on open; return focus to the opener trigger on close.

---

## 3. Settings page anatomy

### Heading and row hierarchy

Every Settings card must follow one strict four-level typographic hierarchy on both desktop and mobile:

1. **Card heading:** `<h3 className="settings-heading">` (`text-base font-semibold leading-tight text-ink`).
2. **Sub-section group label (optional):** `text-xs font-semibold uppercase tracking-wider text-ink-muted` (or `text-xs font-medium text-ink-soft` inside a bordered sub-group) — never underlined, never larger than a row label.
3. **Row label:** `SettingRow` `.setting-label` (`text-sm font-medium text-ink`). **A row label must never be larger than or equal in visual weight to its card heading.**
4. **Row description / meta:** `text-xs text-ink-muted` (below the row label, `mt-0.5`).

- **Do:** Wrap every label + control pair inside a card with `SettingRow` (`web/src/components/common/SettingRow.tsx`).
- **Don't:** Mix `SettingRow` rows (`Code ligatures`, `Chat alerts`) with ad-hoc `<label className="text-xs">` or `<label className="font-medium">` rows (`Auto-save edited files`, `Scheduled jobs` items) inside the same card.

### Grouped sub-sections and master switches

When a card has a master toggle (e.g., `NotificationSettings`, `MobileJobPushSettings`):
- Put the card heading, concise status line (`On · Safari on iOS`), and master `Switch` in the card header row.
- Place dependent rows inside a `<fieldset disabled={!enabled || busy} className="divide-y divide-line disabled:opacity-50">` with uniform vertical padding (`py-2.5`) on every row.
- Separate a secondary sub-group (such as `Chat alerts` and `Quiet hours` under `Mobile push`) with `border-t border-line pt-3` and indent child rows that depend on a nested toggle (`pl-3 border-l border-line` with `divide-y divide-line`) so parent/child ownership is unmistakable.

### Reference layout for list pages

The **2.18.7 Jobs** page (`web/src/components/modals/JobsSettings.tsx`, [reference capture at v2.18.7](https://github.com/pan2013e/meta-harness/blob/v2.18.7/docs/media/screenshots/v2.18.7/workbench/obsidian/28-settings-jobs.png)) is the canonical layout for Settings list pages (`Jobs`, `Personas`):

1. **Top `settings-card` header:** `flex flex-wrap items-start justify-between gap-3` containing an `h3.settings-heading` that differs from the page title (`"Scheduled jobs"`, `"Global personas"`), an optional `HelpBubble` next to the `h3` (never a lone `?` row on mobile), a one-sentence description (`text-xs text-ink-muted`), and the **primary** create button (`Button variant="primary" icon={Plus}`) right-aligned (`New job`, `New persona`).
2. **Loading state:** `<div className="settings-card"><LoadingRows label="Loading …" /></div>`.
3. **Error state:** `<p role="alert" className="text-xs text-neg">…</p>`.
4. **Empty state:** Keep the top `settings-card` header (with its primary create button) and render `<EmptyState icon={…} title="…" hint="One sentence." />` **without** an action button, so there is never a duplicate CTA.
5. **Item list:** Stacked `<article>` cards (`space-y-3`, `rounded-card border border-line bg-panel p-3 sm:p-4`) below the header card:
   - Top row: `min-w-0 flex-1` item title (`h3`, `text-sm font-medium text-ink`), wrapped metadata/description (`text-xs text-ink-soft` / `text-ink-muted`), status `Badge`, and right-aligned `Switch` (when toggleable, paired with visible `"Enabled"` or accessible label).
   - Action row: `flex flex-wrap items-center gap-2` using uniform `Button size="sm"` and `IconButton size="sm"` (`MoreHorizontal` opening `useContextMenu` for `Edit`, `Duplicate`, `Delete`).

Specific list-page conventions:
- **Personas (`GlobalPersonas.tsx`):** Follow the 2.18.7 `JobsSettings` structure verbatim — top `settings-card` with `h3` `"Global personas"` (and `HelpBubble` beside the `h3`), one-sentence description (`"Reuse a harness, model and instructions across chats."`), and primary `New persona` button on the right; stacked persona `<article>` cards below; when empty, keep the header card and render `EmptyState` without an action.
- **Skills (`SkillsSettings.tsx`):** Toolbar holds `HelpBubble` (`?`) + `[Refresh (ghost)]` `[Add skill ▾ (secondary)]` (menu: `From folder…` opening `FolderPickerModal` directly, `From Git…`, `Create skill…`). The **From Git** dialog has autofocused `Repository` (mono) and optional `Subpath` (mono) with `Cancel` / `Install`. The **Create skill** dialog has `Name`, auto-derived editable `Command` (`/slug`, mono), one-line `When agents should use it`, and 10-row mono `Instructions` (`technicalInput`), with `Cancel` / `Create skill`. Keep skill rows' source badges sans, built-in skills' `Enabled` switch visible, and footer path `Skills folder: <path>` + Copy path `IconButton` in `text-xs text-ink-muted`.

### Harness card header anatomy

Apply one responsive layout across `SettingsDialog.tsx` and `HarnessMaintenance.tsx` to **every** harness card (Codex, Claude Code, Antigravity, and custom adapters):
- **Row 1 (identity):** `HarnessAvatar` (`size="sm"`) + harness display name (`text-sm font-semibold whitespace-nowrap`) + status `Badge` (`Available` / `Sign-in required` / `Sign-in unverified`).
- **Row 2 (account):** Plan `Badge` (sans, omit generic `"Google Account"`) + account email (`min-w-0 truncate` with `Tooltip` showing the full address — never character-by-character wrapping) or verified-profile note (`text-xs text-ink-muted`).
- **Actions (`Switch account…`, `Sign out`, profile switch):** Same-size `Button size="sm"` controls from one style family (`secondary` for `Switch account…`, `ghost` or danger-styled `ghost` for `Sign out` — identical `h-7` height and padding; when signed out locally, `[Sign in to separate profile (primary)] [Use default CLI profile (secondary)]`). Right-aligned beside the identity block at `≥640px`; placed on their own wrapped row (`flex flex-wrap items-center gap-2`) below the identity block under `640px`. Put `Check CLI version` as a `ghost sm` button beside the CLI version text.

### Interrupted Git work dialog

In `InterruptedGit.tsx` / `InterruptedGitDialog.tsx`, while any member is busy, show `Waiting for @<handle> to finish` with actions disabled (avoid long loading skeletons). **Save as branch** opens `confirm()` naming the branch before creating it.

### `AdvancedSettings` and `Disclosure`

- Use `AdvancedSettings` (`web/src/components/common/AdvancedSettings.tsx`) only for rarely changed expert controls (profile paths, manual quota calibration, worktree backend overrides).
- Keep the default label `"Advanced"`, pass a computed `changed` count for the badge, and provide a `reset` handler when overrides exist.
- **Don't:** Nest `Disclosure` / `AdvancedSettings` inside another `AdvancedSettings`, or hide the primary workflow action (like adding a skill or creating a persona) inside it.

---

## 4. Controls and primitives

### Component inventory

Always use existing shared primitives instead of raw `<button>`, `<select>`, `<input type="checkbox">`, or HTML `title=` attributes:

| Pattern | Component / Helper | File |
| --- | --- | --- |
| Standard button | `Button` (`primary`, `secondary`, `ghost`, `danger`) | `web/src/components/common/Button.tsx` |
| Icon-only button | `IconButton` (requires `label`) | `web/src/components/common/IconButton.tsx` |
| Enumeration dropdown | `Select` | `web/src/components/common/FormControls.tsx` |
| Boolean toggle | `Switch`, `Checkbox` | `web/src/components/common/FormControls.tsx` |
| Search / filter field | `SearchInput` | `web/src/components/common/FormControls.tsx` |
| Expandable section | `Disclosure`, `AdvancedSettings` | `FormControls.tsx`, `AdvancedSettings.tsx` |
| Numeric value input | `NumberStepper` or styled `<input type="range">` | `web/src/components/common/NumberStepper.tsx` |
| Settings row | `SettingRow` | `web/src/components/common/SettingRow.tsx` |
| Modal / sheet | `ModalDialog` | `web/src/components/modals/ModalDialog.tsx` |
| Confirmation modal | `confirm()` / `ConfirmDialog` | `confirm.ts`, `ConfirmDialog.tsx` |
| Context / dropdown menu | `useContextMenu` / `ContextMenu` | `web/src/components/common/ContextMenu.tsx` |
| Tooltip & Help | `Tooltip`, `HelpBubble` | `Tooltip.tsx`, `HelpBubble.tsx` |
| Status & feedback | `Badge`, `StatusDot`, `EmptyState`, `LoadingRows`, `notifyInApp` | `Badge.tsx`, `Badges.tsx`, `EmptyState.tsx`, `LoadingRows.tsx`, `inAppNotifications.ts` |
| Technical input props | `technicalInput`, `writingAssistantOptOut` | `web/src/components/common/textInput.ts` |

### Buttons and toolbars

- **Variants (`Button`):**
  - `primary`: The single main action of a view, dialog, or card (**max 1 visible per container**).
  - `secondary` (default): Enabled alternatives (`border border-line bg-elevated text-ink`). Never dim enabled button text to `text-ink-muted`.
  - `ghost`: Toolbar buttons, inline card links, and low-emphasis actions.
  - `danger`: Destructive confirmations only (`ConfirmDialog` confirm button, inline confirmed delete).
  - Avoid `variant="plain"` with legacy `.settings-button` / `.mh-btn-primary` classes in new or refactored code.
- **Sizes (`Button`):** `sm` (`h-7`, dense cards/rows), `md` (`h-8`, default), `lg` (`h-10`, dialog footers and touch).
- **Button rows:** `flex flex-wrap items-center gap-2`, left-aligned with the content above. If a section has a single action, put it on the right of the section header instead of creating an orphan row. Order inline actions `primary`, `secondary`, `ghost`.
- **Long actions:** Show immediate busy state via `Button loading={…}` (`aria-busy` + spinner), a determinate progress bar when bytes are known, and a toast (`notifyInApp` / `reportInAppError`) on completion.
- **Toolbars (`IconButton`):** Use one uniform style across an entire toolbar — all `ghost` `IconButton`s grouped by `1px bg-line` dividers (reference: `ImageViewer` `[Zoom out][35%][Zoom in][Fit] | [Copy][Download][Open in new tab] | [Close]`). Never mix boxed and plain icon buttons side by side.

### Numeric inputs vs `Select`

- **Concrete numbers** (agent hop limits, editor font size, timeouts, cache limits):
  - **Do:** Use the shared `NumberStepper` (`web/src/components/common/NumberStepper.tsx`: `−` `IconButton` + numeric `<input inputMode="numeric">` + `+` `IconButton`, enforcing `min`/`max`, paired with an `"App default"` hint / reset button where inheritance applies, and an `"Unlimited"` `Switch` where supported), or a range slider showing the live value beside the label (`Agent hop limit · 12 hops`) with `min`/`max` labels in `text-xs tabular-nums text-ink-muted` beneath the track ends.
  - **Don't:** Use `Select` to list a range of numbers (`2, 3, 4, …, 32`), or build custom one-off `−`/`+` `<Button variant="plain">` pairs with mismatched heights.
- **Enumerations (`Select`):** Use `Select` only for discrete named options (approval mode, harness adapter, model). Never use a raw HTML `<select>`.

### Switches, menus, and confirmations

- **Switch:** Always pair with visible text (`SettingRow` label, or `"Enabled"` beside the switch in list cards). Ensure `pointer-coarse:min-h-11 pointer-coarse:min-w-11` hit area on touch.
- **Menus (`useContextMenu`):** Sentence case items; append `…` when opening a dialog or picker; never repeat a split button's main action inside its dropdown; pass `toggleOnAnchor: true` when tapping the trigger again should close the menu.
- **Confirmations (`confirm()`):** Required for every irreversible or interrupting action (delete chat, delete archived sessions, sign out, discard recovery bundle, save interrupted work as branch, reset advanced settings).
  - State the exact consequences, including stopped agents/turns, affected linked harness conversations, and side effects.
  - For chat deletion, use: `"Agent checkouts, build caches and ignored files are deleted. Uncommitted edits are kept on a recovery branch."` Add the conditional line `"@x has unsaved Git work from an interrupted turn. It will be discarded."` only when it applies. Show a byte size only on the Storage panel's discard confirm for older `-upper`/`-git` bundles.
  - Use `tone: "danger"` for destructive actions (automatically focuses `Cancel`).
- **Tooltips (`Tooltip`) and `HelpBubble`:** Never use raw `title=`. Use `Tooltip` only for supplemental hints or full truncated values (essential values, limits, and reset times must stay visible in the layout). Use `HelpBubble` (`?`) for optional multi-sentence explanations.

---

## 5. Text robustness and wrapping

Every container holding user data, paths, URLs, emails, or long labels must have an explicit overflow strategy and `min-w-0` on flex/grid ancestors:

| Content type | Rule | Tailwind pattern |
| --- | --- | --- |
| Descriptions & prose | Wrap naturally; never clip horizontally | `min-w-0 break-words leading-relaxed` |
| URLs, Git origins, file paths, long IDs | Wrap anywhere in detail views, or truncate with `Tooltip` in single-line cells | `min-w-0 [overflow-wrap:anywhere] select-text font-mono text-xs text-ink-muted` (or `break-all`) |
| Account emails & display names | Never break mid-character; truncate with full value on hover/focus | `<Tooltip asChild text={email}><span className="block min-w-0 truncate text-xs text-ink-muted">{email}</span></Tooltip>` |
| Label / value rows (usage, quotas, storage) | Fixed two-column grid; zero overlap at `280–420px` widths | `grid grid-cols-[minmax(0,1fr)_auto] items-baseline gap-x-3`; label `line-clamp-2 break-words`; value `shrink-0 whitespace-nowrap tabular-nums`; secondary info (reset time) on `col-span-2 text-xs text-ink-muted` |

- **Do:** Test every new card or popover with a 60-character email, a 120-character Git URL, and a 3-sentence description at both `390px` and `1280px`.
- **Don't:** Apply `break-all` or `wrap-break-word` to an email squeezed next to buttons in a cramped flex row, or omit `min-w-0` on a flex child containing `truncate`.

---

## 6. Lists, scroll areas, and Sketchboard scaling

### Filling available height inside sheets

- **Do:** Make list-centric Settings pages (`Packages > Container tools`, `Skills`, `Jobs`, `ImportSessionModal`, `FolderPickerModal`) fill the available height of the dialog/sheet using a flex column chain (`flex h-full min-h-0 flex-col` on the page container and card, `min-h-0 flex-1 overflow-y-auto overscroll-contain` on the list).
- **Don't:** Cap a sheet's primary list with an arbitrary fixed `max-height` such as `.package-list { max-height: min(43dvh, 24rem); }` that leaves half of the screen blank on desktop or tall phones.

### Sticky footers and keyboard-accessible scroll regions

- **Sticky footers:** When a popover or dialog has a sticky footer (`WorkspaceMenu`, `ModalDialog`), give the scrollable body above it `min-h-0 flex-1 overflow-y-auto overscroll-contain` plus bottom padding (`pb-4`) so the last item clears the border cleanly.
- **Focusable scroll regions:** Any scrollable region that contains no focusable children (`PackagesSettings` list, `KeyboardShortcutsModal` list, Appearance code font `<pre>`, `WorkspaceMenu` quota list) must carry `tabIndex={0}` and an `aria-label` (or `role="region"`), with a `:focus-visible` outline.

### Sketchboard zoomed-out cards

Follow `web/src/components/whiteboard/overviewGeometry.ts`:
- Below `OVERVIEW_ZOOM` (`0.7`): render a one-line title (`line-clamp-1`), status, and progress with no overlap.
- Below `EDGE_LABEL_ZOOM` (`0.6`): hide edge labels until hover or focus.
- Anchor arrows to the rendered overview bounds.

---

## 7. Mobile and iOS web-app rules

### Safe areas and viewport tracking

- `trackWorkspaceViewport()` (`web/src/components/common/workspaceViewport.ts`) maintains `--workspace-height` and `--workspace-top` for the visual viewport (soft keyboard open/close and rotation) and sets `data-platform` on `:root`.
- **Every full-bleed surface paints through the safe-area insets; `.app-frame` never paints the inset bands itself.** Consume `--mh-safe-area-top`, `--mh-safe-area-right`, `--mh-safe-area-bottom`, and `--mh-safe-area-left` (defaulting to `env(safe-area-inset-*, 0px)`) directly on each edge-touching surface (workspace header, status wrapper, sidebar drawer, scrim, composer, full-height sheets, bottom sheets, toast stacks, and popovers). Never pad `.app-frame` by the safe-area insets, which traps drawers and scrims inside the padded box and exposes mismatched strips at the top and bottom edges.

### iOS Home Screen web-app status bar and top bar

When installed via Safari **Add to Home Screen** (`display-mode: standalone` / `viewport-fit=cover`):
- **Omit `apple-mobile-web-app-status-bar-style` for every theme:** Do **not** emit `<meta name="apple-mobile-web-app-status-bar-style">` in `web/index.html` or set it in `applyThemeToDom` (keep `viewport-fit=cover` and `meta[name="theme-color"]`). The legacy status-bar tag keeps iOS's Home Screen frosted blur active (`web/e2e/ios-safe-area.spec.ts` asserts the tag is absent).
- **Eligible opaque top surface for WebKit color sampling:** iOS removes the status-bar blur and extends the header color when an opaque, full-width (`≥90%` viewport width) `position: sticky` or `fixed` surface sits at `top: 0`, covers the top-center hit point `(width / 2, 4)`, has an opaque `background-color` (`alpha = 255`, `--mh-panel`), and has **no `backdrop-filter`** on itself or any ancestor.
- **Resting workspace and cold-launch banners:**
  - `.workspace-main-header` sits `position: sticky; top: 0` on iOS and paints opaque `bg-panel` up through `--mh-safe-area-top`.
  - When startup or offline banners are visible, the `.workspace-status` wrapper sits sticky at `top: 0`, carries the `--mh-safe-area-top` padding, and paints opaque `bg-panel` (and the iOS connection banner row uses `bg-panel`), so neither a `0px` nor a `59px` inset exposes translucent `bg-warn-soft` at `(center, 4)`.
- **Drawer, scrim, Settings, and bottom surfaces:**
  - The mobile sidebar drawer (`.workspace-drawer`, opaque `bg-panel`, padding its own top/bottom/left insets) and its backdrop scrim (`position: fixed` on iOS, exact viewport dimensions, translucent, and empty with no children or text so WebKit qualifies it as a dimming layer) sit outside `.workspace-surface` and extend edge-to-edge through both top and bottom insets.
  - `SettingsDialog` (`presentation="mobile-full-height"`), mobile bottom sheets, and the composer consume `--mh-safe-area-*` directly with opaque surfaces, leaving no mismatched band behind the status bar or under the home indicator (`34px`).
- **Known native behavior:**
  - iOS samples the status-bar band color once; it keeps the header color and **does not dim** when the drawer, scrim, or a sheet opens.
  - A live theme switch may need an app relaunch.
  - Because iOS captures status-bar metadata at install, after any change here users must **delete and re-add the Home Screen icon**.
  - `<meta name="theme-color">` does not tint the Home Screen status bar (WebKit bug 325807).

### Touch targets, gestures, and motion

- **Touch targets:** Every interactive element under `@media (pointer: coarse)` must be at least **`44×44px`** (`pointer-coarse:min-h-11 pointer-coarse:min-w-11`). Desktop minimum is `24px` (`h-7` / `h-8`). Audit compact controls (switches, filter chips, Sketchboard toolbar buttons, composer icons, header buttons, close icons).
- **Prevent iOS auto-zoom:** Keep `font-size: 16px` on `<input>`, `<textarea>`, and `[contenteditable="true"]` under `@media (pointer: coarse)`.
- **Native chat selection:** Never block text selection in chat messages. Open action sheets from explicit buttons or long-press on non-text chrome only.
- **Tab ownership.** Each group chat has a separate tab list. A project draft and its project-only files share a draft group. Selecting another chat in the sidebar restores its active tab and split pane. Selecting the current chat or following a reference opens its transcript. Keep inactive shells and editor drafts alive. Scope the tab switcher, numbered shortcuts and Open tab commands to the current group.
- **One overflow button per header:** Never render two `…` (`MoreHorizontal`) buttons or two identical icons next to each other. On mobile, use the active-tab title switcher (`<title> · N ▾`) to open the **Open tabs** popover instead of adding a horizontal scrolling tab strip or a second `…` button.
- **Reduced motion:** Gate every transition, active button press scale (`scale: .97`), spinner, pulse, and sheet/drawer/popover entrance animation behind `motion-safe:` or `@media (prefers-reduced-motion: no-preference)`.

---

## 8. Workspace header and menus

Keep global, session-level, and mobile actions in their designated homes so headers stay uncluttered (`40px` / `2.5rem`) at `390px` and `1280px`:

| Surface | Belongs here | Does NOT belong here |
| --- | --- | --- |
| **Workspace header — Desktop (≥640px)** | A single chat or draft has an unboxed title blended seamlessly into `bg-app` (`sm:border-b-0`). Use borderless closeable tabs (close `×` on active tab and hover/focus) for multiple tabs and non-chat views. Show borderless change totals, icon-only shell, Sketchboard and side-chat tools, and Session actions for orchestrator selection, Quiet updates, Saved versions, and Search chat. Retain contextual navigation for other tabs and Settings when collapsed. | Duplicate controls, standalone orchestrator and Quiet buttons, or a close icon beside a lone chat title |
| **Desktop `Usage and settings` menu** (`WorkspaceMenu.tsx`, sidebar footer) | Scrollable **Subscription usage** list (per-harness name + plan `Badge` sans, optional muted email, compact inline `QuotaMeter` rows, min-width `18rem`); sticky footer with **Settings** and **Log out** (remote only) | `"Google Account"` fake plan badge; Inbox modal trigger; session-specific git/shell tools |
| **Workspace header — Mobile (`<640px`)** (`WorkspaceTabs.tsx`) | Sidebar drawer toggle (with indicator dot for cross-project Attention items); single chat title when 1 tab is open, or an active-tab title switcher (`<title> · N ▾`) opening the **Open tabs** popover with active indicator and per-tab close buttons when multiple tabs are open; contextual Return to chat / Refresh preview (when on non-chat tab); **one** `Workspace actions` (`…`) trigger | Horizontal scrolling multi-tab strips that clip tab titles mid-word; standalone Inbox or Memory buttons; second `…` button for tabs; desktop inline tool buttons |
| **Mobile `…` (`Workspace actions`) sheet** (`WorkspaceTabs.tsx`) | Compact mobile quotas, Quiet updates switch and Search chat; `OrchestratorPicker`; Saved versions; Diff review; Shell; Sketchboard; Side chats; Update available; Settings (including **Project memory**) | Legacy Inbox / `Since you were away` modals; duplicate Open tabs list (handled by the title switcher); duplicate actions already visible on the header strip |

---

## 9. Copy and formatting

- **Sentence case everywhere:** Buttons, headings, menu items, form labels, badges, dialog titles, and status text (`Install from Git`, `Create skill`, `Permission required`, `Import harness session…`, `Not installed`, `Caches and orphan directories`). Reserve `uppercase tracking-wider` strictly for `.settings-group-label` in `SettingsNavigation`.
- **Ellipsis character:** Always use the single Unicode character `…` (`U+2026`), never three ASCII dots `...`. Append `…` to buttons and menu items that open a dialog, picker, or further prompt (`Switch account…`, `From folder…`, `Import harness session…`).
- **Monospace discipline:** Apply `font-mono` only to code, file paths, CLI commands, IDs, slugs, `/skill` commands, `@handle` tokens in technical contexts, and diff stats. Never use `font-mono` for plan names, status badges, model display names, percentages, plain fallback text (`No workspace path`), or prose.
- **Numerals and units:** Use `tabular-nums` for percentages, counters, durations, and storage totals. Format all file and storage sizes in binary IEC units (`B`, `KiB`, `MiB`, `GiB`, `TiB` via `formatBytes`) — never mix `MB`/`GB` with `MiB`/`GiB`.
- **Action and confirm copy:** Be direct and state side effects plainly (`Waiting for @codex to finish`, `Agent checkouts, build caches and ignored files are deleted. Uncommitted edits are kept on a recovery branch.`).

---

## 10. Mandatory UI change checklist

Complete every step below before handing off **any** frontend change. Inside a writable Docker executor, prefix test and capture commands with `bash scripts/test-in-executor.sh --`.

### A. Scope and sibling audit

- [ ] List every screen, modal, popover, and breakpoint affected by the change.
- [ ] **Check all sibling screens that share the pattern.** A fix to one Settings page (e.g., header deduplication on `Skills`, row hierarchy on `Code editor`, numeric stepper on `DraftSessionSettings`, card header on `Codex`) must be audited and applied across every sibling page (`Personas`, `Jobs`, `Mobile push`, `SessionBehaviorSettings`, `Claude`, `Antigravity`, custom harnesses, etc.).

### B. State matrix

Verify every touched surface in all applicable states:
- [ ] **Default / populated** (typical content)
- [ ] **Empty** (`EmptyState` without duplicate CTAs; on list pages with a top header card, `EmptyState` renders without an action button)
- [ ] **Loading** (`LoadingRows` or `Button loading`)
- [ ] **Error** (`role="alert"` inline message or toast)
- [ ] **Long text** (long titles, 3-sentence descriptions, 60-char emails, 120-char Git URLs / paths)
- [ ] **Many items** (scrolling fills available sheet height, sticky footer never clips last row)
- [ ] **Disabled / busy** (controls disabled cleanly with `aria-busy`)
- [ ] **Keyboard & focus** (`Tab` order, `:focus-visible` rings, `Escape` closes and returns focus, scroll regions reachable)

### C. Forbidden patterns (automatic review rejection)

- [ ] No raw `<button>`, `<select>`, `<input type="checkbox">`, or HTML `title=` where a shared primitive exists.
- [ ] No duplicate page titles (especially mobile Settings sheet top bar + detail body).
- [ ] No `Select` containing concrete numbers (use `NumberStepper` or range slider).
- [ ] No row label larger than or equal in visual prominence to its card heading.
- [ ] No horizontal text clipping or character-by-character wrapping of emails/names.
- [ ] No fixed `max-height` cap on a sheet's main list when the list should fill available height.
- [ ] No touch targets under `44×44px` on coarse pointers, and no two identical icons / overflow menus side by side.
- [ ] No `.app-frame` safe-area padding, no `<meta name="apple-mobile-web-app-status-bar-style">`, and no iOS status-bar/home-indicator seam, translucency, or `backdrop-filter` blur over the top bar.
- [ ] No arbitrary px font sizes, hardcoded hex/white colors, Title Case labels, or `...` ASCII ellipses.

### D. Verification and screenshot review commands

1. **Web typecheck, unit tests, and production build:**
   ```bash
   npm --prefix web run typecheck
   npm --prefix web run test
   npm --prefix web run build
   ```
2. **Playwright E2E tests** (build web assets and `mh-test-fixture` first; use targeted `--project` / `--grep` during iteration):
   ```bash
   npm --prefix web run test:e2e -- --project desktop-chromium --project ios-webkit
   ```
3. **Before/after screenshot capture** using the offline fixture across all four themes (`obsidian`, `tokyo-night`, `catppuccin`, `daylight`):
   ```bash
   node scripts/capture-ui-screenshots.mjs --build --theme all --browser webkit --safe-area-top 59 --safe-area-bottom 34 --out ui-review
   ```
   - `390×844` mobile captures are on by default; **never pass `--no-mobile`** for UI changes.
   - `--safe-area-top <px>` (`0–100` px, default `59` when simulating iPhone 15) and `--safe-area-bottom <px>` (`0–100` px, default `34` when simulating) inject `--mh-safe-area-top` / `--mh-safe-area-bottom` on `390×844` captures.
   - Capture every touched screen (plus long-text and empty states) at **`1280×800` desktop** and **`390×844` WebKit iPhone** (`--browser webkit` or Playwright `ios-webkit` project).
   - For header, drawer, sheet, or safe-area changes, pass `--header-comparison` (with `--safe-area-top 59 --safe-area-bottom 34`) to capture resting workspace, drawer-open, Settings, and a mobile sheet in all four themes, and run the safe-area pixel/computed-style E2E (`npm --prefix web run test:e2e -- --project ios-webkit e2e/ios-safe-area.spec.ts`). Verify continuous top/bottom inset pixels at `x = 40` (drawer) and `x = 360` (scrim), opaque non-blurred top surfaces (`alpha = 255`, `backdropFilter = "none"`), the offline connection banner at both `0px` and `59px` top inset, and absence of `apple-mobile-web-app-status-bar-style`. Note that native Home Screen compositing still requires a physical iPhone check after deleting and re-adding the Home Screen icon.
4. **Compare against the previous gallery:** Open the captured PNGs and compare side by side against the previous reviewed gallery under `docs/media/screenshots/` (or the prior release tag in Git history). Every handoff maps each user comment to before/after crops of the affected screens. Do not mark a checklist item complete without visually inspecting the rendered images.
5. **Release gallery validation** (before tagging a release):
   ```bash
   node scripts/check-ui-gallery.mjs vMAJOR.MINOR.PATCH
   ```

---

## Appendix: Anti-patterns seen in history

Every rule in this document responds to a regression verified in Git history (`git log -S`):

| Introduced in | Regression / Incident | Root cause | Guardrail in this doc |
| --- | --- | --- | --- |
| `a312668` | iOS Home Screen status-bar seam, home-indicator gap, and top-bar blur/haze | Two causes: (1) `.app-frame` padded the safe areas itself (`index.css`), trapping the sidebar drawer and scrim inside the padded box so mismatched bands appeared behind the status bar and under the home indicator; (2) on iOS 26+, legacy `apple-mobile-web-app-status-bar-style` (`black-translucent`) keeps a frosted blur active while no full-width opaque sticky top surface covered `(center, 4)` (sources: `rexdotsh/ios-pwa-top-blur`, WebKit bug 317153, WebKit bug 325807). The 2.19.0 per-theme meta change was insufficient. Fixed in 2.19.1: removed `apple-mobile-web-app-status-bar-style` for all themes; moved `--mh-safe-area-*` padding onto full-bleed surfaces (`.workspace-main-header`, `.workspace-status`, `.workspace-drawer`, fixed empty scrim, Settings, and sheets) with opaque `bg-panel` top surfaces at `top: 0`. | [§7 Mobile and iOS](#7-mobile-and-ios-web-app-rules) |
| `a312668` | Half-empty `Packages > Container tools` sheet | `.package-list { max-height: min(43dvh, 24rem); }` artificially capped the list instead of flexing to fill the sheet | [§6 Lists and scroll areas](#6-lists-scroll-areas-and-sketchboard-scaling) |
| `4fa01d2` | Double `"Skills"` and `"Personas"` titles on mobile | `SettingsDialog` added a `sm:hidden` section title (`settingsSectionLabel(section)`) in the mobile top bar while `SkillsSettings` and `GlobalPersonas` kept rendering unconditional `<h2>` headers | [§2 Single page title rule](#single-page-title-rule) |
| `a5a0424`, `4fa01d2`, `80da528` | Mixed text sizes in `Code editor` and `Mobile push` | `Code editor` (`a5a0424`) and `MobileJobPushSettings` (`4fa01d2`) used raw `<label>` rows; `80da528` added `.settings-detail .setting-label { font-size: var(--text-base); }`, inflating `SettingRow` labels on mobile to match card headings while sibling raw labels stayed smaller | [§1 Type scale](#type-scale-and-fonts), [§3 Settings page anatomy](#3-settings-page-anatomy) |
| `d57c38d` | Truncated Git source URLs in `Skills` | `SkillsSettings` rendered `skill.origin` inside `truncate` without line wrapping | [§5 Text robustness](#5-text-robustness-and-wrapping) |
| `80da528` | Character-by-character email wrapping and mismatched action buttons in Harness cards | `SettingsDialog` applied `wrap-break-word` to `probe.profile_email` and `HarnessMaintenance` paired bordered `secondary` `Switch account…` with plain `ghost` `Sign out` inside one flex row | [§3 Harness card header](#harness-card-header-anatomy), [§4 Buttons](#buttons-and-toolbars), [§5 Text robustness](#5-text-robustness-and-wrapping) |
| `d7d9461` | Numeric `Select` dropdown (`2…32`) for `Agent hop limit` in `DraftSessionSettings` | `DraftSessionSettings` (`draft-hops`) used `Select` for concrete numbers instead of a stepper or slider | [§4 Numeric inputs vs Select](#numeric-inputs-vs-select) |
| `80da528` | Overcrowded composer (`Build/Ask/Plan/Review`, `Guidance`, `Workflow`) and `Inbox` crowding the workspace header | Added task-mode/workflow controls to `.composer-toolbar` and placed `<Inbox />` directly in `.workspace-header` instead of `Usage and settings` / mobile `…` | [§2 Chat and composer](#chat-and-composer), [§8 Workspace header and menus](#8-workspace-header-and-menus) |
| `acae25e` | Daylight warning text failed WCAG AA contrast (4.42:1) | Daylight `--mh-warn` was `#b45309` on `--mh-warn-soft` (fixed in `662c5ad` to `#92400e`) | [§1 Color tokens](#color-tokens-and-themes) |
| `9645f49` | Hardcoded `color: white` on bright dark-theme primary buttons | `.sign-in-primary` hardcoded `color: white` instead of `var(--mh-on-brand)` (fixed in `84a3d2a`) | [§1 Color tokens](#color-tokens-and-themes) |
| `4fa01d2` | Touch text selection blocked on chat messages | `LongPressArea` (`.touch-context-row` with `user-select: none; -webkit-touch-callout: none`) wrapped message text in `MessageRow.tsx` (fixed in `662c5ad`) | [§2 Chat and composer](#chat-and-composer), [§7 Touch targets](#touch-targets-gestures-and-motion) |
