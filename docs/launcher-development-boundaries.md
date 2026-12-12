# Launcher Development Boundaries

The deterministic behavior fixtures live in `tests/fixtures/launcher-parity.json`. The contract tests exercise shared search semantics and typed launcher actions; they intentionally do not automate Electron windows or Windows application discovery.

## Ownership

- **NativeHost** is the production launcher and owns the WPF search window, input and selection state, Windows app discovery/launch, icons, Everything integration, tray, global hotkey, login startup, and the Native launcher state store.
- **Native search behavior** implements command parsing, normalization, matching, ranking, pinyin, result limits, app-search memory, and typed actions. The JSON parity fixtures and contract tests describe cross-implementation behavior; changes to those semantics must update the fixtures and relevant implementations.
- **Electron Main** is the on-demand Electron Host in production. It owns Manager, independent plugin windows, finite Node command executions, guarded Manager IPC, the Manager DataStore, the Plugin Registry and the authenticated Named Pipe client to NativeHost. It does not create a production Launcher window, tray icon, global shortcut, or startup entry.
- **Manager** owns website management, Settings UI, translation providers, and other full-page tools. Launcher settings and website changes are projected to NativeHost over the versioned Named Pipe protocol.

## Current behavior baseline

- `?query` searches the selected web engine, `file:query` delegates to Everything, and `/query` searches saved websites only. Manager quick search converts `/query` to ordinary local search. Prefix recognition currently requires the first raw character; leading whitespace before a prefix remains local text.
- Ordinary local search mixes applications and saved websites. `/` mode limits candidates to saved websites. Website names, URL aliases, and descriptions are indexed; opening a website uses its saved ID.
- Search normalizes case, accents and punctuation and supports pinyin. Ordinary app and website rows share eight slots. Plugin features have six slots. Each group gives normal matches priority. For nonblank local queries, the launcher appends translation (up to 20,000 characters) and file search after normal matches, then any remaining app and plugin fallback rows. Prefix modes keep their existing behavior.
- Local app catalog entries can opt in with `over: true`. For plugin projections the Host reserves this flag for built-in translation. Third-party plugins cannot claim a fallback slot. Missing flags default to false. Fallback rows have zero weight, retain source order within each group and use only free slots in that group. The launcher routes built-in translation through its native action even when an older cache omits the flag, passing the query exactly once. The flag does not change plugin grants or accepted input contexts.
- Native launcher row actions distinguish application, website, file, and translation. Web search is a command mode rather than a row action. App and website launches use stable IDs; file launch uses an opaque Everything result ID.
- Plugin Feature rows are keyed by `{ pluginId, featureId }`. Native searches its persisted Host-validated projection locally. With empty history, app and website matches precede plugin matches.
- The launcher keeps up to 50 distinct `pluginId/featureCode/label` keys in `launcher-state.json` under `recentCmdKeys`. Missing history defaults to an empty list. Apps and saved websites use `webtools.apps` and `webtools.websites` with their stable IDs. Plugin history updates after an accepted or completed invocation. This list stays local to the launcher.
- Recent matching commands take priority over scores before each group's limit and across groups in the displayed list. Other hits retain their previous order. History never adds a nonmatch or promotes an `over` action.
- Window Features use the unified activation service and singleton PluginWindowManager. Node command entries execute once in a temporary owned Utility child; Web/HTML commands remain unsupported. Feature-only cold start uses Host readiness, never Manager Renderer readiness. Main revalidates every activation; cached metadata does not confer package, filesystem, secret or capability authority.
- See [Plugin Runtime and Surface Lifecycle](plugin-runtime.md) for projection refresh/cache bounds, safe inline icons, command ownership and Native/Electron shutdown coordination.

## Change rule

- Manager-only UI changes do not need to change the Launcher contract.
- Launcher-only interaction changes usually stay in the UI.
- Changes to command parsing, matching, ranking, memory, result limits, or action payloads update the behavior fixtures and parity tests in the same change.
- Do not test focus, hover, scrolling, drag, shortcut registration, window lifecycle, or external launches as shared search behavior.

## Applications and data ownership

NativeHost owns the production app catalog and launcher-specific persisted state. Catalog IDs are derived from effective launch identity; aliases let duplicate shortcuts remain searchable. Manager continues to own the existing website and translation configuration data and synchronizes the reduced launcher website projection and launcher settings through the Named Pipe protocol. Do not add a second writer for the Manager website schema or expose local filesystem paths to Manager renderer code.

## Parity fixtures

The JSON fixtures use fictional applications, websites, fixed IDs, and fixed memory timestamps without machine paths or user data. Keep them deterministic and update the parity contract when changing shared search semantics. Windows discovery, focus, hover, scrolling, drag, tray, shortcut registration, window lifecycle, and external launches require NativeHost runtime verification; they are not established by the shared contract tests.
