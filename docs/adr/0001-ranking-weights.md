# 0001. Deterministic ranking weights and score range

- Status: accepted
- Date: 2026-12-13
- Deciders: Tracker owner and implementation agent

## Context

Architecture section 7 names the ranking factors but leaves their numeric weights and the cross-project score range unspecified. Golden fixtures and explicit-mode projects require one deterministic formula before ranking can be implemented.

## Decision

Use integer scores. Due contributes `1000 + min(overdue_days, 365)` for overdue tasks, `1000` when due today, and `max(0, 100 - 5 * days_until_due)` for future tasks; no date contributes zero. Priority contributes 300/200/100/0 for high/medium/low/none. Active contributes 50 and pending zero. Blocked contributes -10,000. Creation time is a tie-break only and contributes zero.

Sort by descending score, oldest creation time first, then ascending task ID. Normalize explicit positions onto 0 through 2000, with the first position at 2000 and the last at 0; a single item scores 2000. Keep all constants in `tracker-core`.

## Considered options

### Fixed integer formula — pros / cons

Deterministic, easy to explain, and stable across native and browser implementations. The initial weights may need dogfood tuning, which requires fixture updates.

### Floating-point or learned scoring — pros / cons

Could provide more nuanced ranking, but introduces rounding/platform concerns and makes explanations harder to audit without a demonstrated need.

## Consequences

The blocked penalty puts every blocked task below ordinary unblocked tasks. Explicit projects can share the computed list without a second ranking path. Weight changes are format-compatible but intentionally change list order and golden fixtures.

## Links

- `docs/architecture.md` section 7
- `docs/prd.md` section 7
