# Plugin Window Theme and UI Contract

Phase 6F-4E supplies optional color semantics to the existing Manifest v3 WebContentsView. P1 adds an optional SDK CSS layer for common page controls; plugins are not required to adopt it. No permission, Manifest field, runtime SDK helper, or framework dependency is required.

## UI ownership

| Surface | Owner and guarantee |
| --- | --- |
| Launcher/search input, search results, Feature launch entries | WebTools renders the platform UI and controls its presentation and interaction. |
| Plugin Center, permission/configuration management, existing declarative compatibility pages | WebTools renders the Host-owned surface. |
| Independent Plugin Window shell | Host owns title/icon, outer background, size constraints, focus, reuse and close lifecycle. Windows still controls native titlebar decoration. |
| Plugin content page | The plugin owns HTML/CSS/JS, layout, spacing, typography, controls, icons, navigation and page accessibility. |

A plugin that ignores the variables continues to use its own styles. Its page can differ from the Host and other plugins. Compatibility does not promise visual parity. Host-rendered pages can offer stricter consistency; the SDK stylesheet below is an opt-in authoring aid, not a mandatory Host component contract.

## Theme source and timing

The source is the saved WebTools `AppSettings.theme` value:

- `light` / `dark`: the corresponding palette, independent of the Windows theme.
- `system`: Electron's Windows dark/light signal, updated live through `nativeTheme.updated`.

The Host does not change global `nativeTheme.themeSource` or Windows personalization. A settings change is published only after the existing settings owner accepts/persists it. With NativeHost-managed settings, that owner remains NativeHost; no parallel setting is stored.

For each runtime document, Host CSS installation is attempted after document load and before bridge READY/window reveal. Open windows receive effective-theme changes without a reload. Replacement is serialized, keeps the previous stylesheet until the new one is installed, and is bound to the active runtime generation. Close/revocation/reload releases the subscription and styles; late work cannot style a replacement runtime.

Theme is optional presentation. If insertion fails, the plugin keeps its fallback or previous styling; the failure does not grant capabilities or fault an otherwise valid plugin. A fixed, sanitized warning is emitted. This fallback is not a claim that the new theme was applied.

## CSS scope and values

The entire Host stylesheet is one `:root` rule containing only the following custom properties. Other selectors, element styles, page colors, control styling, fonts, layout, animations and `!important` rules are excluded. The values are fixed Host literals, never plugin CSS or user configuration strings.

| Custom property | Minimal Light | Minimal Dark | Fluenzy Light | Fluenzy Dark |
| --- | --- | --- | --- | --- |
| `--webtools-color-scheme` | `light` | `dark` | `light` | `dark` |
| `--webtools-color-background` | `#ffffff` | `#171717` | `#ffffff` | `#18181b` |
| `--webtools-color-surface` | `#fdfdfd` | `#121212` | `#ffffff` | `#1f1f23` |
| `--webtools-color-surface-raised` | `#f4f4f5` | `#1d1d1d` | `#f5f5f5` | `#242429` |
| `--webtools-color-text` | `#0f0f0f` | `#f5f5f5` | `#0a0a0a` | `#fafafa` |
| `--webtools-color-muted` | `#666666` | `#9a9a9a` | `#737373` | `#a1a1a1` |
| `--webtools-color-border` | `#e8e8e8` | `#282828` | `#e5e5e5` | `#282828` |
| `--webtools-color-accent` | `#171717` | `#e5e5e5` | `#171717` | `#f8fafc` |
| `--webtools-color-accent-foreground` | `#fafafa` | `#171717` | `#fafafa` | `#171717` |
| `--webtools-palette` | `minimal` | `minimal` | `fluenzy` | `fluenzy` |
| `--webtools-radius-card` | `14px` | `14px` | `10px` | `10px` |
| `--webtools-radius-ctrl` | `10px` | `10px` | `8px` | `8px` |

`--webtools-color-scheme` is only a custom property. It does not automatically set the real CSS `color-scheme` property or recolor browser controls. A plugin must consume it explicitly. Likewise, color tokens do not style buttons, spacing, forms or icons automatically.

## Opt-in styles

The following is **plugin-authored CSS**, not Host injection. Save it as `theme.css` in the plugin's own project and customize the business UI as needed:

```css
:root {
  color-scheme: var(--webtools-color-scheme, light dark);
}
body {
  margin: 0;
  color: var(--webtools-color-text, #1b2633);
  background: var(--webtools-color-background, #f3f5f8);
}
.surface {
  background: var(--webtools-color-surface, #fff);
  border: 1px solid var(--webtools-color-border, #e5eaf0);
}
```

Ordinary CSS imports work in every supported framework:

| Framework | Entry integration |
| --- | --- |
| Vanilla | Add `<link rel="stylesheet" href="./theme.css">` or import it from the Vite entry. |
| Vue | `import './theme.css'` in the entry that calls `createApp(App).mount('#app')`. |
| React | `import './theme.css'` in the entry that calls `createRoot(...).render(...)`. |
| Svelte | `import './theme.css'` in the entry that mounts the Svelte component. |

### Optional SDK UI stylesheet

Manifest v3 Web plugins may instead import `@webtools/plugin-sdk/ui.css`. It imports `theme.css`, consumes the same injected color variables, and adds CSS-only classes for:

| Class | Use |
| --- | --- |
| `.wt-container`, `.wt-stack`, `.wt-row`, `.wt-card` | Basic page composition and surfaces |
| `.wt-button`, `.wt-button-primary`, `.wt-button-quiet` | Buttons and actions |
| `.wt-field`, `.wt-label`, `.wt-input`, `.wt-select`, `.wt-textarea`, `.wt-switch` | Labeled fields and a checkbox switch |
| `.wt-list`, `.wt-list-item`, `.wt-menu`, `.wt-menu-item` | Lists and menu-like choices |
| `.wt-tag`, `.wt-icon` | Compact status and inline icons |
| `.wt-tooltip[data-tooltip]`, `.wt-loading`, `.wt-spinner` | Tooltip and loading presentation |
| `.wt-empty`, `.wt-error` | Empty and error feedback |
| `.wt-muted`, `.wt-small`, `.wt-break-words`, `.wt-truncate` | Common text treatments |

The stylesheet defines `--wt-*` aliases from the Host color tokens, a Segoe UI/YaHei font stack, 4/8/12/16/24 px spacing, 6/9/14 px radii, and visible keyboard focus styles. It adds no JavaScript or component runtime. Inline SVG icons inherit `currentColor`; the SDK does not bundle an icon font or impose a particular icon set.

Import it from the Web entry using the normal bundler import in Vue, React, Svelte or Vanilla. The generated starter imports `@webtools/plugin-sdk/ui.css` before `web/src/style.css`, so local rules naturally override the shared defaults. Authors may also omit the import, or import only `theme.css` when they want the color variables without the base rules/classes. CSS pixels scale with the WebContents device scale factor; `rem`, `clamp()` and the narrow-width rules support user zoom and smaller plugin windows.

CSS variable consumers update through the CSS cascade when the Host replaces values. No bridge call or theme-event SDK helper is needed. Public helpers/starter synchronization belong to Phase 6F-5.

The injected value represents the **effective WebTools preference**, including a saved light/dark override. `prefers-color-scheme` and `matchMedia` represent the runtime's system preference and may differ from an explicit WebTools preference. Use the injected variable when following WebTools; use a media query when deliberately following the OS independently. In WebTools `system` mode the variables follow Windows automatically.

Fallbacks allow the same page to run outside a themed Host. A plugin that does not use any variable keeps its own style and may not adapt to the Host theme at all.

## Accessibility and limitations

Authors remain responsible for semantic controls, labels, tab order, visible focus, keyboard use, scaling and contrast of their own composition. Host window behavior does not repair inaccessible content.

The inherited palette's text/surface contrast is 15.31:1 (light) and 16.00:1 (dark); muted/surface is 5.16:1 and 6.86:1. The accent-foreground/accent pair is **4.19:1 in light mode** and 8.77:1 in dark mode. The light accent pair does not meet 4.5:1 for normal-size text: use it for large text/non-text accents, or choose an author-controlled accessible pairing. Theme tokens alone do not imply WCAG compliance. Values use the approved existing palette; this phase does not redesign Manager colors.

No mandatory Host UI kit, required style library, plugin migration, arbitrary CSS input, theme capability/permission, or plugin access to global settings is introduced. The optional SDK CSS does not alter installed pages unless they import it. Existing declarative pages keep their Host renderer; this CSS contract targets independent Manifest v3 Window Features.

## uTools reference boundary

Official uTools documentation describes [developer-authored Web front ends](https://next.u-tools.cn/docs/development/plugin-architecture.html), [Feature metadata](https://next.u-tools.cn/docs/development/plugin-json.html), [theme detection and `prefers-color-scheme`](https://next.u-tools.cn/docs/api-reference/system.html), and [`insertCSS()` on custom windows](https://next.u-tools.cn/docs/api-reference/window.html). Those APIs do not establish that every plugin page is forcibly restyled or must use one component library. Local 7.8.0 ASAR observations and the installer PE are separate evidence sources; see the approved 6F-4E implementation plan for their limits.
