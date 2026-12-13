# 59-honeypot-trap-law

**Status:** REVIEWED (rewritten 2026-12-06, see "What this rule used to say" below. Found in a review of rules untouched for 150+ days: the decoy files and monitors it describes do not exist.)

## Rule

There is no honeypot infrastructure: no decoy directory, no `inotify` monitor, no decoy prompts on a bus, no automatic quarantine. There is no working trap at all: the one hook that looks like one is wired but cannot fire.

## What actually exists

| Mechanism | Where |
|---|---|
| Canary string echo check (**inert**) | `core/hooks/canary-token-guard.sh`, a Stop hook wired in `.claude/settings.json`. It checks the transcript for canary strings, but nothing plants them in the model's context (no companion SessionStart or UserPromptSubmit hook exists), so it can never fire. Its own header says it must not be reported as working detection. Building the missing half is a separate decision |
| Honey-vault check in the AST scanner | `core/gates/sovereign-interceptor.js`; **unwired**, see `51-sovereign-runtime-law.md` |
| A code comment that mentions `HONEY_*` variables | `src/chat/mod.rs`; not a trap |

## What does not exist

- `core/secrets_backup/`, `.env.production` as a canary, fake keys, `inotify` watches, decoy prompts, a `POTENTIAL_DEFECTOR` flag, a trust-score drop of 50 or an alert to a SIEM.

Do not create decoy files that look like real secrets without a design that says where they are monitored and what happens on a hit; an unmonitored decoy only adds a file that looks like a credential.

## Prohibited

```
- Claiming agents are monitored by honeypots
- Citing this rule to justify quarantining or penalising an agent
```

## References

- `core/hooks/canary-token-guard.sh`, `core/gates/sovereign-interceptor.js`, `52-secrets-vault-law.md`

## What this rule used to say

Before this rewrite: ghost directories (`core/secrets_backup/`, a fake `.env.production`) watched with `inotify`, fake keys in a honey-vault, decoy prompts injected into a swarm bus, immediate quarantine on any touch and a trust-score penalty of 50. Neither the directories nor the monitors, the bus injection or the quarantine exist.
