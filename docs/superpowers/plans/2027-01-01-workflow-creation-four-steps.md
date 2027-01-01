# Workflow creation steps Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** Use one fixed-size four-step creation wizard with a skipped, disabled import step for blank drafts.

**Architecture:** ResourceForm retains one modal with a persistent header, step menu, and footer. One source choice feeds an optional embedded import and the shared name step, keeping imported data staged until the user enters the editor. Embedded picker/preview controls use the fixed footer without adding another modal.

**Tech Stack:** React, Radix, Tailwind, Vitest, Chromium.

**Spec:** `docs/superpowers/specs/2026-12-31-workflow-creation-dialog-design.md` (fixed four-step section).

## Global Constraints

- Same outer size within each viewport. Only content scrolls; mobile steps remain visible and usable.
- Default route starts at step 2, explicit template link keeps its selected template, blank skips disabled step 3, both paths require a name. No writes before explicit save.
- Do not recreate branches for this work; no production release. Preserve existing permissions, converter review, standalone import/export and the copied preview database.

## Review Focus

- Returning from the name step follows the source branch and preserves current import review.
- Changing the source invalidates any previous import result; no step-menu bypass or empty names.
- Stable outer rectangle and footer across desktop, tablet and phone; overflow confined to content.
- Template generation in flight locks navigation and close; failed generation stays in step 3.
- Existing data, standalone choosers and saved export remain unchanged.

## Tasks

- [x] Add regressions for disabled step 3, required naming and fixed geometry; verify RED.
- [x] Implement the four-step modal, source staging, and shared embedded navigation; verify GREEN.
- [x] Update browser fixtures, run browser verification, package and check 4297 using the same copied database.
