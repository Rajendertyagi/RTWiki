-- Stage 2 (WP-2-B2): persisted plain-text preview for dashboard/list cards.
ALTER TABLE pages ADD COLUMN preview_text TEXT NOT NULL DEFAULT '';
