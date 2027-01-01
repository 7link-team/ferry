# Workflow creation dialog Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Restore pre-canvas creation to a modal with clickable steps and open directly at source selection for the entry type.

**Architecture:** Keep ResourceForm’s existing draft/import logic. Use a Radix dialog and responsive step navigation, with the corresponding read-only view of the list behind the modal and the isolated editor still owning draft editing.

**Tech Stack:** React, Radix, Tailwind, Vitest, Playwright.

**Spec:** `docs/superpowers/specs/2026-12-31-workflow-creation-dialog-design.md`

## Global Constraints

- Stay on main without committing or publishing this trial; keep the same preview database copy.
- No registry, API, save, export, or historical-data changes. Keep permissions and existing scoped imports.
- Desktop/tablet side steps, phone top steps; no clipped controls at 320px.

## Review Focus

- Default source step, keyboard step selection and Escape.
- Switching routes without mounting a canvas, and blocking unavailable types.
- Linked template opens above the wizard and returns to it on cancel.
- Open imports without saving; nested dismiss does not close the wizard.
- Compact mobile modal keeps actions reachable and import choices adjacent.

## Tasks

- [x] Write ResourceForm/App regressions and confirm the modal assertion fails on the current page.
- [x] Implement step menu and modal with existing draft/import callbacks; rerun targeted tests.
- [x] Update browser fixtures and run the Web suite, Chromium, embed build and local preview checks.
