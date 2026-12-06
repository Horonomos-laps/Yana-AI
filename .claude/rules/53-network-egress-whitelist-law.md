# 53-network-egress-whitelist-law

**Status:** REVIEWED (rewritten 2026-12-06, see "What this rule used to say" below. Found in a review of rules untouched for 150+ days: the egress proxy it describes was never built.)

## Rule

There is no egress proxy and no `YANA_EGRESS_ALLOWLIST`. An agent's `curl`, `wget` or `fetch()` is not filtered by destination. Protection against sending data to the wrong place comes from the places below, and from a person approving the command.

## What actually exists

| Where | What it does |
|---|---|
| `src/design/fetch.rs` | `yana-rt design extract <url>`: only http and https, no credentials in the URL, a destination that is or resolves to a private or internal address is refused, redirects are switched off and each of at most 5 hops is checked before it is contacted |
| `src/capability/egress.rs` | Outbound HTTPS for the web tools: every address is checked against the private-address test, no proxy, redirects followed one hop at a time with each destination checked first |
| `src/model/provider.rs`, `src/research.rs` | The HTTP client is built with redirects off (`max_redirects(0)`) |
| `core/hooks/supply-chain-guard.sh`, `tool-proxy-enforcer.sh` | Block pipe-to-shell and subshell tricks in a Bash command |
| `core/config/egress-allowlist.json` | A list of hosts. No hook or program reads it; treat it as a draft |
| `network-egress-law.md` | The SSRF threat model and the checks to apply by hand |

## What does not exist

- No proxy that every outbound request must use, no DNS-over-HTTPS pinning, no TLS certificate pinning.
- No pinning of the resolved address: `egress.rs` and `design/fetch.rs` resolve the name for the check and the HTTP client resolves it again when it connects, so a DNS answer that changes in between is not caught (`egress.rs` documents this as accepted residual risk). `network-egress-law.md` asks for `--resolve` pinning; no code does it.
- No limit on which hosts a shell command can reach. The checks above cover only the tools named in the table.
- No deep inspection of request bodies, no per-window request limits, no automatic quarantine of a sender.
- No Ed25519 signatures on messages between agents.

## Prohibited

```
- Treating a command as safe to run because "egress is whitelisted": it is not
- Citing core/config/egress-allowlist.json as an enforced list
- Sending raw secrets in a request (52-secrets-vault-law.md)
```

## References

- `network-egress-law.md`, `src/design/fetch.rs`, `core/config/egress-allowlist.json`

## What this rule used to say

Before this rewrite: all outbound requests had to go through an egress proxy limited to `YANA_EGRESS_ALLOWLIST` (Anthropic, OpenAI, npm, GitHub raw), with deep packet inspection of bodies, rate limits of 20 requests per 10 seconds and 300 per 300 seconds with auto-quarantine, pinned TLS certificates and Ed25519-signed bus messages. None of those components exist in the code.
