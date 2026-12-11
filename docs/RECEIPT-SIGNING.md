# Signed receipts

Yana writes two kinds of records that other people may want to rely on:

- **Authority records**: `.yana-ai/authority-receipts.jsonl` (one line per decision: allow, deny, approval required) and `.yana-ai/execution-receipts.jsonl` (one line per tool run).
- **Evidence receipts**: the `YANA-EVIDENCE v2` line that `yana-rt evidence run <cmd>` appends to a command's output.

Both are signed with Ed25519. Someone who has your **public** key can check, without trusting you or the agent, that a record was signed by the holder of the matching secret key and that nothing in it changed afterwards. Authority records are also chained, so a deleted, inserted or reordered line is reported.

## What a signature does and does not prove

| It proves | It does not prove |
|---|---|
| The record was signed by whoever held this secret key | That the decision was correct, or that the command did what its name says |
| Not one signed byte changed since signing | That the clock was right (the time is the signer's own claim) |
| For authority logs: no line was removed from, inserted into or moved within the signed part | That a log and its checkpoint were not rolled back together by someone who can write the state directory (see "Truncation") |
| | That nobody else could sign: **any process running as the same user can read the secret key and sign anything** |

That last point is the main limit. The key is a 0600 file in your account. An agent that runs as you can read it. A signature therefore protects you from someone who does NOT have the key (a reviewer editing a file, a copy of the log passed around, a stray script without access to your state directory). It does not stop an agent with your permissions from forging records. Closing that needs a key the agent's process cannot read (a hardware key, the OS keychain behind a prompt, a separate signing service). That is not built.

## Where the key lives

One key per user, created the first time something is signed:

| Platform | State directory |
|---|---|
| any, if set | `$YANA_STATE_DIR` |
| Linux, macOS | `$XDG_STATE_HOME/yana-ai`, else `~/.local/state/yana-ai` |
| Windows | `%LOCALAPPDATA%\yana-ai` |

Files in it: `signing-key.hex` (secret, 64 lowercase hex characters and a line feed, mode 0600, directory 0700) and `signing-key.pub` (public, same format). It is never inside a project checkout, so it is not committed by accident. The secret is never printed or logged. Yana refuses to use a secret file that other users can read.

`YANA_STATE_DIR` is checked before use. It must be an absolute path without `..`, outside the current directory and outside any directory that contains a `.git` entry. On Unix the directory must be a real directory (not a symlink), owned by the current user, and not writable by group or others. A directory that fails is refused with an error; Yana does not fall back to another location.

The **key ID** is the SHA-256 of the 32 raw public-key bytes, as 64 lowercase hex characters. Records carry it so a verifier knows which key to use.

## Getting and trusting the public key

```bash
yana-rt evidence public-key > yana-signing.pub
```

The file is 64 lowercase hex characters followed by one line feed. The key ID is printed to stderr.

What matters is how the verifier gets the key. If the same channel that delivers the log also delivers the key, an attacker who controls that channel replaces both. Obtain the public key (or at least its key ID) **out of band**: read the key ID aloud, commit the `.pub` file to a repository the verifier already trusts, put it in a signed release note. The key ID is the short thing to compare.

## Verifying

Authority logs, run in the project directory:

```bash
yana-rt authority verify --public-key yana-signing.pub
yana-rt authority verify --public-key yana-signing.pub --strict   # legacy lines become problems
yana-rt authority verify --json
```

Without `--public-key` the local `signing-key.pub` is used. That is fine for your own check, but it is not independent evidence: whoever can rewrite the logs and your state directory can replace that file too.

Exit code 0 is the only "intact". 2 means problems were found, 1 means the check could not run.

Evidence receipts:

```bash
yana-rt evidence run cargo test > result.txt
yana-rt evidence verify --public-key yana-signing.pub --receipt result.txt
# or: cat result.txt | yana-rt evidence verify --public-key yana-signing.pub
```

| Exit | Meaning |
|---|---|
| 0 | Authentic: signed by this key, output and exit status unchanged |
| 2 | Forged, altered, unsigned, malformed, or signed by another key |
| 3 | Legacy v1 receipt: cannot be verified, **not** verified |
| 1 | The check could not run (unreadable file, bad public key) |

## Formats

### Authority records

Each JSON line gains four fields:

| Field | Meaning |
|---|---|
| `seq` | 0 for the first signed line of a log, then +1 each line |
| `prev_hash` | SHA-256 (hex) of the previous line exactly as stored, without the line feed. 64 zeros if there is no previous line |
| `key_id` | Key ID of the signer |
| `sig` | Ed25519 signature (128 hex) over the canonical bytes below |

Canonical bytes: a domain line (`YANA-AUTHORITY-DECISION v2` or `YANA-AUTHORITY-EXECUTION v2`), then each field in a fixed order as `name:<byte length>:<value>` plus a line feed; an absent optional value is `name:-`. The chain fields come last. Because every value is length-prefixed, no value can change where another field starts, and the encoding does not depend on how the JSON was formatted. The exact order is in `src/runtime/receipt.rs` (`signing_bytes`) and pinned by tests.

The decision log and the execution log are separate chains. Lines written by earlier versions have no `sig`: they are **legacy**. Legacy lines are readable and are counted, never reported as verified, and may only appear before the first signed line. The first signed line carries, in `prev_hash`, a digest of **every** legacy line (domain `YANA-LEGACY-PREFIX v2`, then each legacy line hash in order), so editing, removing or reordering any legacy line is reported, but nothing vouches for who wrote them. A log with no legacy lines starts from 64 zeros.

A record that carries a field outside the schema is rejected as unreadable, so unsigned extra data cannot ride along inside a signed line.

**Started and completed.** Before a tool runs, Yana writes a signed execution record with outcome `started`; after the tool returns it writes the completion record with the same `invocation_id`. If the start record cannot be written, the tool does not run. If the completion record cannot be written, the turn stops with an error and the exit status is non-zero. A start with no completion (a crash, a kill, a failed write) is reported as `execution_incomplete`.

If Yana cannot sign or cannot append (no key and none can be created, a read-only home directory, a failed checkpoint write), the record is **not written**, the cause goes to stderr, and the action fails closed: an allowed decision becomes a denial, a tool whose start record failed does not run. An unsigned line inside a signed chain would look the same as tampering.

### Evidence receipts

```
YANA-EVIDENCE v2 ed25519 <key_id> <exit> <output_sha256> <argv_sha256> <time> <id> <sig>
```

- `output_sha256`: SHA-256 of the command output (stdout then stderr, ending in a line feed).
- `argv_sha256`: SHA-256 of the canonical argument vector: for each argument its length as a big-endian 64-bit integer, then its bytes. `["a b"]` and `["a","b"]` hash differently.
- `time`: RFC 3339, UTC, ends in `Z`, whole seconds.
- `id`: 128 random bits as 32 lowercase hex characters.
- Every field is one token. A field containing a line feed or a space is rejected when signing and when verifying.
- `sig` covers a domain line `YANA-EVIDENCE v2` followed by `version`, `algorithm`, `key_id`, `exit`, `output_sha256`, `argv_sha256`, `time`, `id`, encoded as above.

Version 1 receipts (`YANA-EVIDENCE v1 ...`, HMAC with the shared `YANA_EVIDENCE_KEY`) are **legacy**. They cannot be verified with a public key, and `YANA_EVIDENCE_KEY` is no longer read. Verification reports them as legacy, not verified.

## Truncation

A shorter, perfectly valid chain cannot show that more lines once existed, so each log has a **checkpoint**: its latest `seq` and head hash, stored as `<state dir>/checkpoints/<sha256 of the log path>.json` (mode 0600), outside the checkout. Yana compares it with the log before every append and refuses to append when the log is shorter than, or different from, what the checkpoint recorded. `authority verify` makes the same comparison and reports:

| Code | Meaning |
|---|---|
| `tail_truncated` | The log ends before the checkpointed `seq`, or the line at that `seq` has a different hash |
| `checkpoint_mismatch` | The checkpoint does not match the log (rolled back, edited or from another log) |
| `checkpoint_unreadable` | The checkpoint file exists and cannot be read or parsed |

A log with no checkpoint yet is pinned by its next append. Limits: a process running as the same user can delete the checkpoint, or roll the checkpoint back together with the log, and no check inside that account can tell. `authority verify` also prints the head of each log; record it somewhere the writer cannot change (a ticket, a signed commit, another machine) to catch that case.

## Key loss and rotation

- **Lost secret** (file deleted, disk gone): old records still verify with the saved public key. New records need a new key; Yana creates one on the next write. Keep a copy of every `.pub` file you have ever published.
- **Rotation**: move `signing-key.hex` and `signing-key.pub` out of the state directory (do not delete the `.pub`). The next write creates a new key. The chain continues across the change: the first line signed by the new key links to the last line of the old one, and `seq` keeps counting. Verify a log that spans a rotation by passing every public key: `--public-key old.pub --public-key new.pub`. A record signed by a key you did not pass is reported as `unknown_key`.
- **Suspected leak**: treat everything signed after the possible leak as unproven. Rotate, tell verifiers the old key ID is untrusted from a date, and do not rely on signatures from the old key for later records.
- There is no revocation list and no timestamp authority. The `time` in a record is the signer's own clock.

## Summary of failure codes (`authority verify`)

| Code | Meaning |
|---|---|
| `bad_signature` | A signed line was edited (or signed with a different key than it names) |
| `chain_broken` | A line was deleted, inserted, reordered or edited before this point |
| `unknown_key` | Signed by a key that is not among the trusted keys |
| `no_public_key` | Signed records exist and no public key was available |
| `signature_missing` | Chain fields present but no signature, or the reverse |
| `unsigned_after_signed` | An unsigned line after signed ones (inserted, or signature stripped) |
| `legacy_unverified` | `--strict` and unsigned legacy lines exist |
| `unreadable_decision_line`, `unreadable_execution_line` | A line is not valid JSON for its record type, or has a field outside it |
| `execution_incomplete`, `execution_without_start`, `duplicate_execution_start`, `duplicate_execution_completion` | A start with no completion, a completion with no start, or a repeated record |
| `execution_*`, `duplicate_decision_id` | Consistency between the two logs, unchanged from before |
