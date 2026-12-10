# ADR-035: Authored-HTML Bridge (Accepted Risk)

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner sign-off 2026-12-08, accepting the exfiltration risk) |
| **Date** | 2026-12-08 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | Nothing. It extends the authored-HTML preview of [ADR-032](ADR-032-html-note-single-document.md) and mirrors the bridge pattern of [ADR-028](ADR-028-render-note-isolated-runtime.md). |
| **Remains unchanged** | The opaque-origin sandbox (`sandbox="allow-scripts"`, never `allow-same-origin`), the per-preview channel, strict message schemas, the app-wide CSP, and the preview-only CSP ([ADR-032](ADR-032-html-note-single-document.md)). |

## Context

Authored HTML could execute its own scripts (ADR-032) but could not reach RTWiki's notes. JSX notes already have a narrow, validated bridge (`readNote`/`createNote`/`showMessage`, ADR-028). Adding the same capability to HTML notes would let an HTML note render another note's content or list the tree.

The obstacle is exfiltration. The HTML preview now allows HTTPS resources and HTTPS API requests (owner decision 2026-12-07), so a bridge that hands note data to authored code would also give that code a way to send the data to an external host. A strict-CSP mode would remove that channel but would also break copied web pages; an allowlist of destinations is configurable but easy to misconfigure.

## Decision

1. **Build the bridge and accept the risk.** The owner accepts that authored HTML is now trusted like a local script: it may read notes and send them anywhere the network allows. This is the same trust model Trilium uses for render scripts, made explicit here.
2. **Read-only operation set:** `readNote(id)` returns `{id, title, pageType, content}` (content capped at 256 KiB), `listPages()` returns up to 100 `{id, title, pageType}`, `showMessage(text)` shows a notice in the preview. Nothing writable.
3. **The parent is the only data source.** The handler in `PreviewFrame` fetches from the app's own same-origin API; no database handle, token or arbitrary request function crosses to the frame.
4. **Validation is unchanged in kind:** source identity (`event.source === iframe.contentWindow`), strict Zod schema both directions, exact per-preview channel ID, per-operation argument validation, a 20-requests/second sliding rate limit, a 10 s request timeout and bounded payload/response sizes.
5. **The bridge exists only when authored JavaScript is enabled.** Inert previews (and File Note HTML) keep the srcdoc path with no bridge installation.
6. **One preview system.** No new server, port or iframe; the sandbox and CSP are unchanged.

## Consequences

**Positive:** HTML notes can compose other notes and show messages; the implementation reuses the proven bridge discipline; no new origin or server surface.

**Negative:** authored HTML can now read the wiki and exfiltrate it over HTTPS. The sandbox protects the host (DOM, cookies, storage, database), but not the data the bridge deliberately hands over.

## Risks

| Risk | Likelihood | Mitigation |
|------|-----------|------------|
| Malicious HTML note exfiltrates notes | Medium (accepted) | Owner sign-off; read-only ops; rate limit; the page must be authored or imported deliberately |
| Oversized response memory pressure | Low | Content capped at 256 KiB, list at 100 entries, payloads bounded |
| Spoofed bridge messages | Low | Source identity + strict schema + exact channel; unknown messages ignored |

## Revisit Conditions

If a strict-CSP or allowlisted-destination mode is later wanted, or if the bridge is extended with writable operations, that requires a new ADR and a fresh security review.
