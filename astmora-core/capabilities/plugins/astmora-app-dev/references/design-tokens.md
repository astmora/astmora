# Astmora Workbench Unified Design System (for Apps)

Community and official apps should feel indistinguishable from built-in Astmora Workbench screens
across **Light**, **Dark**, and **Ivory** themes.

---

## 1. Official Color Palette & Surface Hierarchy

**Critical Dark-Mode Depth Rule**:
Sidebar / secondary rails are **darkest (`#0b0e0e`)** → main canvas is **mid (`#121515`)** →
cards/modals are **elevated (`#181d1d`)**. Never make sidebars brighter than the main canvas in dark mode.

| Semantic Role | Light (`:root`) | Dark (`.dark`) | Ivory (`data-theme="ivory"`) |
| :--- | :--- | :--- | :--- |
| **Sidebar / Rail** | `#eef1f5` | `#0b0e0e` | `#ece5d9` |
| **Main Canvas (`bg`)** | `#f6f8fa` | `#121515` | `#f5f0e7` |
| **Elevated Card (`card`)** | `#ffffff` | `#181d1d` | `#fffdf9` |
| **Subtle Surface (`muted`)** | `#edf0f5` | `#1e2424` | `#ede6da` |
| **Primary Text (`fg`)** | `#1c2127` | `#f2f5f4` | `#23201b` |
| **Secondary Text** | `#4c5560` | `#a8b2b0` | `#5c5449` |
| **Muted Label Text** | `#66707e` | `#869290` | `#82796c` |
| **Hairline Border** | `#dfe4ec` | `#232b2a` | `#dfd7c8` |
| **Strong Border** | `#cad2de` | `#323e3d` | `#cec4b2` |
| **Brand Jade (`brand`)** | `#16774e` | `#1e8755` | `#1f6f47` |
| **Brand Text / Link** | `#146c46` | `#5ad497` | `#1d6943` |
| **Selected Item Tint** | `#dff0e7` | `#1a2420` | `#dde8dc` |
| **Destructive / Error** | `#c0392b` | `#d9534f` | `#b44338` |
| **Warning** | `#b87003` | `#e5a93c` | `#b87003` |

---

## 2. Host-Injected CSS Variables

Astmora automatically applies live `--astmora-*` CSS variables onto the app `container` and updates
them whenever the user toggles themes:

```css
/* Always provide clean fallbacks matching Astmora Dark/Light */
:host {
  --bg: var(--astmora-bg, var(--background, #121515));
  --panel: var(--astmora-panel, var(--sidebar, #0b0e0e));
  --card: var(--astmora-card, var(--card, #181d1d));
  --fg: var(--astmora-fg, var(--foreground, #f2f5f4));
  --fg-muted: var(--astmora-muted-fg, var(--muted-foreground, #96a09e));
  --border: var(--astmora-border, var(--border, #232b2a));
  --brand: var(--astmora-brand, #16774e);
  --brand-bright: var(--astmora-brand-bright, #5ad497);
}
```

---

## 3. Styling & Layout Guardrails

1. **Strict CSS Isolation**:
   - Prefer **Shadow DOM** (`container.attachShadow({ mode: 'open' })`), OR prefix every selector with `.app-<id> ...`.
   - **Never** write bare element or universal selectors (`*`, `html`, `body`, `button`, `input`, `table`) in unscoped CSS files — `astmora_app_tool.py validate --strict` rejects them because they leak into Workbench chrome.
2. **Restrained Jade Accent**:
   - Use solid `--brand` primarily for the single primary CTA button.
   - For active tabs, selected sidebar rows, and pills, prefer tinted surfaces (`rgba(30, 135, 85, 0.14)` + `1px solid rgba(90, 212, 151, 0.28)` + `--brand-bright` text) instead of giant saturated green blocks.
3. **Typography & Readability**:
   - Sans: `"Inter", -apple-system, BlinkMacSystemFont, "PingFang SC", sans-serif`
   - Mono (IDs, numbers, timestamps, code): `"JetBrains Mono", ui-monospace, monospace` + `font-variant-numeric: tabular-nums`.
   - Maintain **>= 4.5:1 WCAG AA contrast** on table headers, timestamps, and secondary labels in dark mode (avoid `#687371` or darker for readable data!).
4. **Responsive Layout**:
   - Support BOTH full-screen `page` surface AND narrow `workbench_panel` (`360px–480px`) surface cleanly without clipping selects, inputs, or model names (`min-width: 0` on flex children, full-width stacked inputs in narrow containers).
   - On wide desktop screens, fill available width fluidly instead of trapping tables inside a narrow centered box.
