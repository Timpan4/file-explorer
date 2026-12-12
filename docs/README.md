# Docs index

Documentation for the Linux-first file explorer built on GPUI. Read the product intent first, then the architecture, the workflow, and the handbook.

## Start here

- [COSMIC setup, usage and isolated integration tests](cosmic.md)

- [Product vision](product-vision.md): identity, UX posture, performance posture, and safety.
- [Architecture blueprint](architecture-blueprint.md): crate boundaries, state ownership, listing, and stale-result handling.
- [Design brief](../DESIGN.md): visual and interaction authority.

## Workflow

- [Development workflow](development-workflow.md): setup, commands, dependency policy, checks, and CI.
- [Engineering handbook](handbook/): code organization, file size, hygiene, and the completion checklist.
- [Contributor guide](../CONTRIBUTING.md): contributor setup, scope, checks, and hand-off.

## Decisions

- [Architecture decision records](decisions/): locked-in decisions and ADR triggers.
- [Agent guide](../AGENTS.md): agent-facing architecture, GPUI Kit rules, UX rules, verification, and Git workflow.

## Tracking

- [Roadmap](../ROADMAP.md): feature order, phases, budgets, and non-negotiables.
- [TODOs](../TODOS.md): near-term backlog.
- [Arch packaging, upgrades and rollback](release.md)
- [Release performance measurements](performance.md)
- [GitHub backlog review](backlog.md)

## Shortcuts

- Shell and UI behavior: [product vision](product-vision.md), [design brief](../DESIGN.md), and [code organization](handbook/code-organization.md).
- Filesystem and listing behavior: [architecture blueprint](architecture-blueprint.md), [development workflow](development-workflow.md), and [ADR 0002](decisions/0002-gpui-linux-first.md), which keeps the Rust-owned filesystem rule from ADR 0001.
- Finishing work: [PR and agent checklist](handbook/pr-checklist.md).
