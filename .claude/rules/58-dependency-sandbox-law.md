# 58-dependency-sandbox-law

**Status:** REVIEWED (rewritten 2026-12-06, see "What this rule used to say" below. Found in a review of rules untouched for 150+ days: the internal package proxy it describes was never built.)

## Rule

There is no internal package proxy, no `approved-packages.json` and no hash manifest that blocks an install. `npm install` and `pip install` reach the public registries. What exists is a set of checks on the install command and on the lock files.

## What actually exists

| Check | Where |
|---|---|
| Block pipe-to-shell, installs from non-registry sources, lookalike package names | `core/hooks/supply-chain-guard.sh` (PreToolUse, wired) |
| Audit new imports with `pip-audit` or `npm audit` after a write | `core/hooks/dependency-safety-gate.sh` (PostToolUse, wired) |
| Install policy for agents: vet the package, ask before installing | `44-supply-chain-vetting.md`, `dependency-vetting-law.md`: behavioural, the agent applies them |
| Lock files committed and audited in CI | `npm audit` and CodeQL jobs on pull requests |
| Dependabot updates | GitHub Dependabot, merged by a person |

## What does not exist

- No `YANA_NPM_PROXY` or `YANA_PIP_PROXY`, no SHA-512 pin manifest, no `SUPPLY_CHAIN_TAMPER` alert.
- No block on `postinstall` scripts at runtime and no check that `require()` targets are pre-approved.

## Prohibited

```
- Installing a package the checks above have not looked at, or without saying so
- Describing the install path as "sandboxed" or "hash-verified at runtime"
- Cloning an external repository during a task without saying so
```

## References

- `44-supply-chain-vetting.md`, `dependency-vetting-law.md`, `slsa-artifact-law.md`
- `core/hooks/supply-chain-guard.sh`, `core/hooks/dependency-safety-gate.sh`

## What this rule used to say

Before this rewrite: agents could not install from the public internet at runtime; every request went to an internal proxy that checked `approved-packages.json`, verified a SHA-512 hash and served from cache, with `SUPPLY_CHAIN_BLOCK` and `SUPPLY_CHAIN_TAMPER` events and no lifecycle scripts. No proxy, manifest or hash check exists, and the environment variables it names are used nowhere.
