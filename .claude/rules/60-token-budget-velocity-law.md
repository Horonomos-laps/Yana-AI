# 60-token-budget-velocity-law

**Status:** REVIEWED (rewritten 2026-12-06, see "What this rule used to say" below. Found in a review of rules untouched for 150+ days: the budget tree and velocity caps it describes were never built.)

## Rule

Token use is watched by percentage thresholds and by a failure circuit breaker, not by a daily budget tree or a sliding-window cap. No request is estimated or rejected before it is sent.

## What actually exists

| Mechanism | Where | What it does |
|---|---|---|
| Percentage alerts | `core/hooks/budget-sentinel.sh` (PostToolUse, wired) | 50% info, 80% warn, 90% single-agent mode, 95% critical; does not block |
| Block spawning new agents when little budget is left | `core/hooks/agent-budget-gate.sh` (PreToolUse, wired) | Reads `sentinel.json`; blocks a new agent at 10% left or less, but only when `CLAUDE_CONTEXT_TOKENS_REMAINING` is set (it defaults to 0); whether Claude Code sets it was not verified |
| Circuit breaker on repeated failures | `core/hooks/token-budget-guard.sh`, `src/guard/token_budget.rs` | Opens after 5 consecutive failed attempts; see `56-circuit-breaker-law.md` |
| Cost warnings for known expensive commands | `core/hooks/cost-guard.sh` (**not wired**: no entry in `.claude/settings.json`) | Would warn or block full E2E runs and unscoped scans; it does not meter tokens |
| Token budget policy | `token-budget-policy.md` | Per-session limits and model routing, applied by the agent |

## What does not exist

- No `YANA_DAILY_TOKEN_BUDGET`, no `YANA_AGENT_TOKEN_CAP`, no orchestrator/executor/reserve pools.
- No 10-second, 60-second or 300-second velocity windows and no automatic suspension.
- No pre-request token estimate and no rejection before the call; no detection of cost attacks by repeated phrases and no trust-score penalty.

## Prohibited

```
- Claiming a request was "within budget" without the sentinel or a measured number
- Treating the percentage alerts as a limit: they warn, they do not stop a session
- Setting a bypass variable to get past an open circuit instead of fixing the cause
```

## References

- `core/hooks/budget-sentinel.sh`, `agent-budget-gate.sh`, `token-budget-guard.sh`, `cost-guard.sh`
- `50-financial-deadman-switch-law.md`, `56-circuit-breaker-law.md`, `token-budget-policy.md`

## What this rule used to say

Before this rewrite: a hierarchical credit tree (global daily budget, 40% orchestrator pool, 50% executor pool, 10% reserve), velocity caps of 2,000 tokens per 10 seconds, 8,000 per 60 seconds and 20,000 per 300 seconds, a mandatory pre-request estimate with rejection, injection-cost detection with a 20-point penalty, and a dead-man confirmation at 80% of the daily budget. The environment variables it names are used nowhere in the code.
