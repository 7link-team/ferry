# Pipeline creation layout implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans for inline execution. Steps use checkbox syntax.

**Goal:** Separate type and source selection from the editor and remove its auxiliary tools row.

**Architecture:** ResourceForm owns creation steps, stored export and the unified settings entrance. ActionsEditor owns YAML mutations and provides the variable reference context to supported fields.

**Tech Stack:** React, TypeScript, Radix UI, Vitest and Playwright.

**Spec:** User-approved design: choose type first → start blank or import → edit; saved server version only for exports; one settings entrance; local variable triggers next to eligible fields.

## Global constraints

- Keep permissions, import review, YAML round-trips, job/step settings and template access unchanged. No new API or persistence.
- Keep edits and verification on main; use the same 4297 preview database copy.

## Review focus

- Direct new links, type switching before draft entry, and isolated clone flows.
- Cancel either import without opening or replacing the canvas.
- A saved export must not contain unsaved edits.
- Keyboard focus and cursor insertion from a supported field, never a read-only field.
- No secondary toolbar or type switch at mobile widths after entering the canvas.

## Tasks

- [x] Add create-flow and editor regressions; verify they fail on the current layout.
- [x] Gate new forms by type and source; move cross-platform import and saved export to their owners; merge the settings surface.
- [x] Scope Radix variable popovers to expression fields and preserve existing reference calculations.
- [x] Run targeted and browser workflows against an isolated fixture, build and verify 4297.
