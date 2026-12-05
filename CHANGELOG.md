# Changelog

## 0.8.0 · 2026-12-05

### Added

- Workspaces. Each workspace has its own terminals, their order and the selected one. A single list of terminal components keeps the PTY and xterm.js instance of every session when workspaces are switched, so SSH sessions and local processes keep running. Tab IDs are shared across workspaces, and the limit of 12 tabs applies to the whole application.
- Up to four terminal windows per workspace: the inactive ones in one row on top, the active one below taking the full width and about half of the height. Every added terminal — SSH, local terminal or a server from the sidebar — gets a window of its own. A fifth is refused with a message; nothing that is already open is closed or replaced.
- A sidebar section lists the open sessions of all workspaces, grouped by workspace. Dragging a session onto a workspace moves it there without reconnecting or restarting its process: it leaves the previous workspace and becomes active in the new one. A workspace that already holds four terminals refuses the move, and the session stays where it was. From 0.8.0 on this is no longer a requirement of the following releases: it stays as it is and is not checked further.
- Any server from the sidebar can be dropped onto the work area to open a new SSH session, with the same host key check as adding an SSH terminal.
- Workspaces, tabs, terminal windows and their layout are carried through encrypted synchronization and backups. The layout is stored as one sync record, and its conflicts are resolved by the existing three-way merge. The binary containers and encryption parameters are unchanged, and earlier sync containers are read. After the layout has been published, every device needs support for sync schema 2.
- New backups use schema 3 and contain the application data. SSH configuration and keys can still be restored from backups of schemas 1 and 2.
- Deleting an SSH server. The button on the server's card opens a confirmation naming the server. Only that server's `Host` block is removed from `~/.ssh/config`, and a copy of the file is saved first. A block shared by several servers, or defined twice, is left alone with a message. The item “Delete server” is also in the context menu of a server in the sidebar and in the list.

### Changed

- Selecting a terminal in the top row swaps it with the active window; the other windows keep their places.
- Closing a window leaves no empty placeholder: the remaining windows of the row take the freed space, and when the active terminal is closed, one of the remaining terminals becomes active.
- The layout is formed automatically; the Split side and Split stack buttons were removed. Workspaces saved by earlier development builds keep their split trees as they were. A tree with more than four areas accepts no new terminals until some are closed.
- A restored workspace starts with no running sessions: its tabs wait for an explicit start, and a saved SSH tab goes through the same host key check.
- Deleting a workspace ends its sessions after a confirmation; deleting the last one creates an empty default workspace.
- The monitoring area is shared by all workspaces and is managed separately from the terminal layout.
- A layout that differs from the synchronized one stays in the settings until an explicit decision, also after a restart. Replacing the layout is available after all running and finished tabs are closed by hand. Monitoring of servers that arrive through synchronization or import is paused until it is resumed by hand.
- App Lock clears the visible and background terminal buffers and discards input and output queued before locking. Locking does not end processes or connections. The further polish of App Lock is planned for 1.0.

### Fixed

- Selecting a top-row terminal by clicking into it now makes it the active one, like its heading does: the two windows swap their places. Before, the focus turned the layout into one the app no longer recognised: headings showed numbers, and switching by heading or tab and the packing of windows after closing stopped working.
- Drag and drop from the sidebar no longer depends on reading the drag's data while the drag is over a target: the browser lists the drag's type but hands out no data, so the targets — the work area and the workspace headings — take the drag that this page started.
- The work area of an empty workspace takes the first server. Its only section with the drop handlers was hidden, so there was nowhere to drop the server.
- After unlocking, each terminal says that the session goes on and sends its size again, so that a full-screen program repaints. The screen used to stay empty until new output arrived: App Lock clears the buffers, and nothing redrew them.
- The page receives the backend's lock event, so a lock started by the backend, for example after the timeout, is shown at once. The subscription had been rejected by the permissions since 0.6.3.


## 0.7.2 · 2026-12-04

### Changed

- Adopted the system font and shared shadcn-svelte Button and Dialog components across the main interface.
- Extended the custom colour to the workspace, sidebar, dialogs and controls in both light and dark themes. Existing colour preferences are retained, the default palette can be restored, and the terminal keeps its own colours.

### Fixed

- Restored the New SSH Host dialog in the sidebar. Add now shows its disabled state for an invalid alias, and Refresh list works while terminal tabs are open.
- SSH tabs show available SHA-256 fingerprints for an unknown host and require explicit acceptance before saving its key in `known_hosts`. A changed known key is rejected.
