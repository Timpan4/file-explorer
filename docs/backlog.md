# Linux backlog review

The September 2026 [repository audit](https://github.com/Timpan4/file-explorer/issues/81) describes the Tauri application at `8279e57`. Main at `4afb33b` builds a Rust and GPUI application. The root Cargo.lock governs the workspace. There is no TypeScript renderer, Vite development server, WebView CSP or nested Tauri workspace. The excluded Windows shell crate remains for the future port.

## Retired issues

The following five tickets were closed as **Not planned** on 12 December 2026. Their original targets were removed.

| Issue | Retired target |
| --- | --- |
| [#50](https://github.com/Timpan4/file-explorer/issues/50) | Nullable TypeScript IPC payloads |
| [#53](https://github.com/Timpan4/file-explorer/issues/53) | TypeScript escape checks |
| [#54](https://github.com/Timpan4/file-explorer/issues/54) | Nested src-tauri lockfile |
| [#55](https://github.com/Timpan4/file-explorer/issues/55) | Vite dependency update |
| [#79](https://github.com/Timpan4/file-explorer/issues/79) | WebView content security policy |

## Evidence in the current branch

| Issue | Verification |
| --- | --- |
| [#26](https://github.com/Timpan4/file-explorer/issues/26) | A controlled directory iterator and [Wayland measurements](performance.md) distinguish the provisional rows from the complete list. |
| [#32](https://github.com/Timpan4/file-explorer/issues/32) | A failed refresh retains a read-only snapshot. A failed navigation clears the previous path's rows. Pane and drive tests exercise retry. |
| [#52](https://github.com/Timpan4/file-explorer/issues/52) | Enumeration errors fail the pass. Metadata read failures identify the affected path and leave other entries usable. |
| [#60](https://github.com/Timpan4/file-explorer/issues/60) | [The session policy](decisions/0014-window-sessions.md) is covered by storage, GPUI and real process restart tests. |
| [#61](https://github.com/Timpan4/file-explorer/issues/61) | [Repeatable release workloads](performance.md) cover listing, navigation, sorting, scrolling, filtering, walking a tree and copying a file. |
| [#80](https://github.com/Timpan4/file-explorer/issues/80) | The [roadmap](../ROADMAP.md), [TODOs](../TODOS.md) and [release guide](release.md) now separate Linux evidence from open work. |

Keep these issues open for review against the published branch. Retain the Windows-specific backlog, including Recycle Bin behavior, native clipboard, shell menus and Windows release verification. Linux coverage cannot satisfy those criteria. The queue, settings and navigation tickets with older implementation names still contain useful behavior requirements.
