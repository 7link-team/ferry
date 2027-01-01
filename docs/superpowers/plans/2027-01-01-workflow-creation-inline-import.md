# Workflow creation inline import Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Keep template selection and external conversion in one persistent creation dialog.

**Architecture:** ResourceForm owns the one modal and its source subview. The template chooser and converter expose explicit embedded presentations; converter confirmation is in-content for that presentation only.

**Tech Stack:** React, Radix, Tailwind, Vitest, Chromium.

**Spec:** `docs/superpowers/specs/2026-12-31-workflow-creation-dialog-design.md`, inline import follow-up.

## Global Constraints

- Keep default step 2, no pre-confirmation canvas or record write, existing permissions and standalone import/export behavior.
- Preserve responsive step navigation, close control, accessible focus and the original preview database copy.
- No API changes, publishing or commits for this preview.

## Review Focus

- Direct template links enter the embedded parameter panel; leaving it still returns to source selection.
- The same modal DOM and steps persist through both imports and external confirmation.
- A pending template operation cannot be double-submitted or race with source/type changes.
- Mobile layout does not hide controls or introduce page-level horizontal overflow.
- External import retains converted data and review decisions when backing out of inline confirmation.

## Tasks

- [x] Add and run a regression for the persistent modal and same-dialog import confirmation.
- [x] Add embedded panels while preserving standalone behavior and existing navigation.
- [x] Verify unit tests and Chromium across widths; package and verify 4297 with the same database copy.
