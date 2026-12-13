# 51-sovereign-runtime-law

**Status:** REVIEWED (rewritten 2026-12-06, see "What this rule used to say" below. Found in a review of rules untouched for 150+ days: it described a runtime gate that no hook calls.)

## Rule

There is no runtime gate that scans agent-generated code before it runs. `core/gates/sovereign-interceptor.js` exists and does real AST analysis, but it is **not wired into any hook** (`grep -c sovereign-interceptor .claude/settings.json` returns 0), so nothing in a live session calls it. Running it by hand against a specific file is allowed and useful; it is not an automatic protection.

## What actually protects execution today

| Mechanism | File | What it does |
|---|---|---|
| Destructive-command guard | `core/hooks/guard-destructive.sh`, `src/guard/portable.rs` | Blocks destructive command shapes in the command text, including inside an interpreter's `-c`/`-e` flag and a bare `eval` |
| Subshell and pipe-to-interpreter block | `core/hooks/tool-proxy-enforcer.sh` | PreToolUse on Bash; blocks `$()`, backticks, `<()`, `${}` and pipes into an interpreter |
| Supply chain guard | `core/hooks/supply-chain-guard.sh` | Blocks pipe-to-shell installs and installs from non-registry sources |
| Human approval | `human-gate-policy.md`, `git-push-enforcement.md` | A person confirms anything irreversible |

The first three are hooks wired in `.claude/settings.json`; the fourth is a behavioural rule, not a hook. None of them parses agent-written code for `eval()`, dynamic `require()` or `process.env`; they look at commands.

## Prohibited

```
- Describing sovereign-interceptor.js as a live gate
- Citing this rule as the reason generated code is safe to run
- Wiring the interceptor into a hook without the review in 54-bft-consensus-law.md
```

## References

- `core/gates/sovereign-interceptor.js`: real, unwired
- `61-code-signing-law.md`: same finding, reviewed earlier
- `49-immutable-infrastructure-law.md`: the real content guards

## What this rule used to say

Before this rewrite: every piece of agent-generated JavaScript, Python or shell had to pass `sovereign-interceptor.js` before running, with a command allow-list, a honey-vault check, exit code 3 on violation, a trust-score penalty of 15 points and quarantine below a threshold. The script is real, but no hook runs it, no trust-score feed exists for the penalty, and nothing quarantines an agent.
