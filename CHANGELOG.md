# Changelog

## 0.7.2 · 2026-12-04

### Changed

- Adopted the system font and shared shadcn-svelte Button and Dialog components across the main interface.
- Extended the custom colour to the workspace, sidebar, dialogs and controls in both light and dark themes. Existing colour preferences are retained, the default palette can be restored, and the terminal keeps its own colours.

### Fixed

- Restored the New SSH Host dialog in the sidebar. Add now shows its disabled state for an invalid alias, and Refresh list works while terminal tabs are open.
- SSH tabs show available SHA-256 fingerprints for an unknown host and require explicit acceptance before saving its key in `known_hosts`. A changed known key is rejected.
