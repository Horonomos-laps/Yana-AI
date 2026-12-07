# 52-secrets-vault-law

**Status:** REVIEWED (rewritten 2026-12-06, see "What this rule used to say" below. Found in a review of rules untouched for 150+ days: the one-time-token gateway it describes was never built.)

## Rule

Agents must not read, print, copy or commit secrets (API keys, tokens, passwords, connection strings). Today that rests on three real things and on agent behaviour, not on a gateway.

## What actually exists

| Need | Real mechanism |
|---|---|
| Keep a provider key out of project files | `yana-rt os credential set\|remove\|status <provider>` stores it in the macOS Keychain, service `yana-ai` (`src/os/key_store.rs`, `src/os/platform/macos/secrets.rs`). Only the headless chat protocol and the model listing read it; terminal chat, the task runner and failover still read environment variables, and `custom` and plain-http providers never get a stored key. macOS only; `YANA_NO_KEY_STORE` turns the read off |
| Warn when an agent goes looking for secret files | `core/hooks/token-scope-guard.sh`: advisory, a warning, not a boundary |
| Do not log secrets | `core/hooks/audit-log.sh` writes `[REDACTED]` for paths and content that look like secrets (`55-observability-telemetry-law.md`) |
| Detect a prompt-extraction attempt | **Nothing works today.** `core/hooks/canary-token-guard.sh` is wired as a Stop hook, but nothing plants its canary strings in the model's context, so it can never fire (its own header says so) |
| Never write env or key files | `03-privilege-isolation.md`, a behavioural rule enforced by `YANA_SCOPE_OK` |

## What does not exist

- No one-time-token gateway, no `core/vault/`, no 5-second token lifetime, no memory zeroization.
- No encryption of the L1/L2 memory store.
- No agent identity keys and no key rotation every 100 requests.
- No quarantine or trust-score penalty when a secret appears in a log; the redaction above is the only response.
- No working detector for a prompt-extraction attempt (see the table).

## Prohibited

```
- Reading, printing or committing .env files, keys, tokens or credentials
- Passing a secret as a command-line argument or writing it to any file, including /tmp
- Claiming a secret was "handled by the vault": there is no vault
- Typing a secret into a cloud AI session (see 68-principal-confidentiality-law.md)
```

## References

- `core/hooks/token-scope-guard.sh`, `core/hooks/audit-log.sh`, `core/hooks/canary-token-guard.sh`
- `03-privilege-isolation.md`, `66-client-secret-encryption-law.md`, `68-principal-confidentiality-law.md`
- `src/os/platform/macos/secrets.rs`: the Keychain store

## What this rule used to say

Before this rewrite: every secret request went through a `core/vault/` gateway that issued a one-time token with a 5-second lifetime and zeroized the key bytes afterwards, L1/L2 memory was encrypted with AES-256-GCM and PBKDF2, agent ECC identity keys rotated every 100 requests with the rotation logged to a Merkle chain, and a honey-vault of fake `STRIPE_SECRET_KEY`/`OPENAI_API_KEY` variables quarantined any agent that touched them (exit 7). None of that exists: there is no `core/vault/` directory, and `src/vault/` is a notes store, not a secret store.
