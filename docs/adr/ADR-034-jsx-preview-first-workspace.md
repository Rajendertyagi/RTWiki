# ADR-034: JSX Note Preview-First Workspace

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner-authorised via the preview-first editor plan, 2026-12-08) |
| **Date** | 2026-12-08 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | Only the workspace-surface description of [ADR-031](ADR-031-jsx-note-direct-source.md) (the stacked editor + frame). ADR-031's direct-source, one-tree-row and disabled-by-default decisions remain. |
| **Remains unchanged** | The isolated `sandbox="allow-scripts"` frame without `allow-same-origin`, its in-`srcdoc` CSP with `connect-src 'none'`, the versioned bridge and its allowlisted operations, the watchdog, the oxbox compiler, and Render's no-host-storage rule ([ADR-028](ADR-028-render-note-isolated-runtime.md), [ADR-007](ADR-007-sandboxed-custom-content.md)). The HTML preview's HTTPS/storage decision ([ADR-032](ADR-032-html-note-single-document.md)) does **not** extend here. |

## Context

The JSX Note workspace stacked the source editor above the render frame, and its only toolbar control was the Enable-rendering badge. A fresh note therefore opened on an editor plus a “Rendering is disabled” placeholder, with no way to read the rendered result on its own and no view switch at all. Every other page type now opens on its rendered form (HTML, Markdown), so JSX was the outlier.

## Decision

1. The workspace opens in **preview-only** view. One trailing **Edit/Preview** button in the shared toolbar (beside the existing Enable-rendering badge and the JSX/TSX language selector) switches views.
2. The editor pane is hidden with a **CSS class only**: the same outer container and the same mounted `CodeEditor` remain in both views, so switching preserves undo history, caret and scroll, and the render frame is never remounted by the toggle.
3. The preview pane states are explicit:
   - `enabled=false`: the disabled notice with an **Enable rendering** button (persists through the existing toggle path).
   - enabled with empty source: “Nothing to render yet. Click Edit to write some JSX.”
   - compile error: the existing red alert stays in the preview pane, with Edit available.
   - runtime/watchdog error: the existing frame alert, with Edit available.
   - ready: the rendered frame.
4. No schema (`enabled` default stays `false`), sandbox, bridge or compiler change. Render keeps no network egress and no host storage.
5. The toolbar integration keeps the `onToolbarTrailingReady` + `DocumentToolbar` seam; JSX is not moved onto `SourceToolbarBridge`.

## Consequences

**Positive:** JSX notes read like every other note type; a fresh note explains what to do instead of showing a dead placeholder; toggling is free (no remount) and state is preserved.

**Negative:** the editor is not visible until Edit is pressed, so source-level errors are one click away; the compile error is still shown in the preview pane to compensate.

## Risks

| Risk | Likelihood | Mitigation |
|------|-----------|------------|
| A user looks for the source and does not see the Edit button | Low | The button is in the standard trailing slot next to the enable badge; the disabled/empty states point to it. |
| Hidden-but-mounted editor keeps stale state | Low | The draft is already state-driven; visibility changes nothing about saving. |

## Revisit Conditions

If Render gains a split view preference, or if a JSX note needs the editor and frame visible together by default for a specific workflow.
