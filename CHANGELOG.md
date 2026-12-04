# Changelog

## 0.8.0 · 2026-12-04

### Added

- Workspaces: several workspaces, each with its own terminals. Sessions of other workspaces keep running while you switch.
- Each workspace shows up to four terminal windows: three in a row above the active one. Every added terminal, including a server dropped from the sidebar, gets a window of its own. A fifth is refused with a message; nothing that is already open is closed or replaced.
- The sidebar lists the open sessions of all workspaces. Dragging a session onto a workspace moves it there without reconnecting or restarting its process; a workspace that already holds four terminals refuses the move.

### Changed

- Selecting a terminal swaps it with the active window; connections and local processes keep running.
- Closing a window leaves no empty placeholder. When the active terminal is closed, one of the remaining terminals takes its place.
- The Split side and Split stack buttons were removed and the layout is formed automatically. Existing layouts are kept as they were; one with more than four areas accepts no new terminals until some are closed.
## 0.7.2 · 2026-12-04

### Changed

- Adopted the system font and shared shadcn-svelte Button and Dialog components across the main interface.
- Extended the custom colour to the workspace, sidebar, dialogs and controls in both light and dark themes. Existing colour preferences are retained, the default palette can be restored, and the terminal keeps its own colours.

### Fixed

- Restored the New SSH Host dialog in the sidebar. Add now shows its disabled state for an invalid alias, and Refresh list works while terminal tabs are open.
- SSH tabs show available SHA-256 fingerprints for an unknown host and require explicit acceptance before saving its key in `known_hosts`. A changed known key is rejected.
