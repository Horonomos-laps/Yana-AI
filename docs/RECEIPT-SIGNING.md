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

`YANA_STATE_DIR` is checked before use. It must be an absolute path without `..`. Yana resolves every symlink in it first and checks the resolved path, which must be outside the current directory and outside any directory that contains a `.git` entry; the resolved path is the one used. On Unix that directory must be owned by the current user and not writable by group or others. A directory that fails is refused with an error; Yana does not fall back to another location.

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

### Logs from an earlier revision of this branch

An earlier revision of this change (before the signed `started` records and the legacy-prefix digest) wrote signed v2 records that the current verifier does not accept: it requires a signed start for every completion and binds the whole legacy prefix. That revision was never merged or released, so there is no compatibility path. If you ran it, move its `.yana-ai/*-receipts.jsonl` files aside; Yana starts a new chain, with the old lines counted as legacy.

## Truncation

A shorter, perfectly valid chain cannot show that more lines once existed, so each log has a **checkpoint**: its latest `seq` and head hash, stored as `<state dir>/checkpoints/<sha256 of the log path>.json` (mode 0600; the path is made absolute and folded lexically, never resolved through the file system, so removing a symlink to the log directory does not change which checkpoint is looked up. The flip side: the same log reached through two different spellings of its directory, or a checkout that is renamed or moved, gets a different checkpoint, and the next append pins the log afresh. `authority verify --strict` reports `checkpoint_missing` in that case), outside the checkout. Yana compares it with the log before every append and refuses to append when the log is shorter than, or different from, what the checkpoint recorded. `authority verify` makes the same comparison and reports:

| Code | Meaning |
|---|---|
| `tail_truncated` | The log ends before the checkpointed `seq`, or the line at that `seq` has a different hash |
| `checkpoint_mismatch` | The checkpoint does not match the log (rolled back, edited or from another log) |
| `checkpoint_unreadable` | The checkpoint file exists and cannot be read or parsed |
| `checkpoint_missing` | `--strict` only: the log has signed records and no saved checkpoint, so a cut-off end could not be detected. A log copied from another machine always lacks one |

A log with no checkpoint yet is pinned by its next append. When a log is one record ahead of its checkpoint (a process stopped between appending and saving), the append goes ahead only if that last record carries a valid signature by the current key; an unsigned or foreign line there is refused. After a key rotation, a record left behind by a crash and signed by the old key is refused the same way; move the log aside to continue. Log appends are synced to disk, and the checkpoint's directory is synced after each rename. Limits: a process running as the same user can delete the checkpoint, or roll the checkpoint back together with the log, and no check inside that account can tell. `authority verify` also prints the head of each log; record it somewhere the writer cannot change (a ticket, a signed commit, another machine) to catch that case.

## What the guards cover, and known escape hatches

Two hooks keep agent tool calls away from the key, the logs and the hook wiring. Both are string-level checks on the tool's arguments. They are not a sandbox: a process running as your user can still read the key by other means.

| Tool call | Checked by | What is refused |
|---|---|---|
| Bash | `guard-blast-radius.sh` | A command that names the key file or the state directory; common write forms (`>`, `>>`, `rm`, `mv`, `cp`, `find -delete`) aimed at protected paths, including the receipt logs and the live hook wiring |
| Read, Grep, Glob, NotebookEdit, Write, Edit, MultiEdit, MCP and file-named tools | `guard-self-mod.sh` | A path, glob or MCP argument that names the key file or the state directory (absolute, relative, `~`, `$HOME`, `$XDG_STATE_HOME`, any case, through a symlink or the spelling of a symlinked `YANA_STATE_DIR`), a Grep rooted at a directory that contains it, and writes to Yana's protected files, the receipt logs and the live hook wiring. For MCP tools the protected files are tested like this. Every `mcp__*` tool is checked unless its own name (the part after the server name, split into words) has a read word (read, get, list, search, find, view, fetch, show, stat, info, query, describe, tree, head, cat, ls) and no write or shell word, so `rm`, `mv`, `touch` and unknown names are covered. Every string value and every object key is a candidate, a string that holds JSON is parsed, and a string with line breaks is read for patch headers (`*** Update File:`, `diff --git`, `+++`). A string with whitespace in it (after trimming) is prose and is skipped unless it is an absolute path, so a relative file name that contains a space, such as `core/rules/my rule.md`, is not checked; this is a limit of the design, and an agent that chooses such a name gets past this check, so the guard stops accidental and ordinary writes, not a deliberate one. A bare word with no `/`, `\` or `.` is skipped. A tool whose name has a shell word (shell, bash, exec, run, command, process, spawn, powershell, python, repl, eval, ssh, interact, console and similar) also has its strings split into words. A call with more than 20,000 path-like strings is refused. The word lists are not exhaustive: a name with a read word and a write verb that is not in the list (for example `get_and_sync`) is treated as read-only Each candidate is tested as given, percent-decoded, without a `file:` URI wrapper (any case, `file:/`, `file://`, `file://localhost/`, query and fragment removed), with `\` read as `/`, cut at a NUL, without trailing dots and spaces, and, for a relative path without whitespace, joined to the hook's working directory. Strings of any length are tested. A value that is exactly a protected path, such as a Slack message `core/rules`, is refused. For the key itself, every string value and object key (and JSON inside a string) is tested: a string that looks like a path (no whitespace, at most 1024 bytes) is checked in all the spellings above, and other text only for a literal key file name, so a pull request body that mentions the state directory is not refused |

The checkpoint files sit in the state directory, so the same state-directory check covers them. A payload that is empty, not a JSON object or has no string `tool_name` is refused, and so is a file tool (Read, Write, Edit, Grep, Glob and the file-named tools) with a path field that is not a string or a list of strings; MCP tools skip such a field. A `yana-rt` that crashes is a block, not an allow, and so is an unexpected failure inside either wrapper script (they use no temp files). Absolute paths are matched against the project root from `YANA_REPO_ROOT`, then `CLAUDE_PROJECT_DIR`, then the current directory, so a Bash `cd` into a subdirectory does not change what counts as protected.

The live hook wiring that agents cannot write is `.claude/settings.json`, `.claude/settings.local.json`, `.claude/hooks/`, `.codex/hooks/` and `.codex/hooks.json`. `core/scripts/` and `core/config/` are not on that list: agents edit them daily, and `core-lock.json` detects a change after the fact. Writes to `core/hooks/`, `core/rules/` and `core/gates/` are refused by the protected-files list. `~/.claude/settings.json` lives outside the checkout, so no repo-relative list can cover it.

Known escape hatches and limits:

- **`YANA_BLAST_BYPASS=1`** switches off `guard-blast-radius.sh`, including its key check. Set it only in the shell that starts the tool. Each use is appended to `.claude/state/blast-bypass.log` and announced on stderr and in `additionalContext`. The log is a local file an agent with write access could edit, so it is a visibility aid, not an audit trail.
- **`YANA_TIMEOUT_BYPASS=1`** makes `hook-timeout-guard.sh` skip the hook it wraps. Every use is appended to `.claude/state/hook-timeouts.log` and announced on stderr. For `guard-self-mod.sh` and `guard-blast-radius.sh`, the two hooks that protect the key, the receipt logs and the hook wiring, the variable is ignored: they run anyway, and the attempt is logged as `bypass-ignored`. For these two the wrapper also fails closed: a timeout kill, an invalid `YANA_HOOK_TIMEOUT` (it falls back to 30 seconds), a temp file that cannot be created, a missing script and any exit code other than 0 or 2 end in a deny (exit 2, logged as `deny-fail-closed`). The match uses the file name of the path and of its symlink target. It still skips every other wrapped hook, including `audit-log.sh`, whose entries are then missing from the chain for those calls. A `.claude/settings.json` `env` block can set the variable, and write access to that file also lets an agent remove the wrapper, so the write guard above is what protects the file.
- **`yana-rt` missing or older than the subcommand.** `guard-blast-radius.sh` then falls back to a substring scan for the key names and fails closed on a match, but it skips the rest of the blast-radius check. `guard-self-mod.sh` allows the call and records it in `.claude/state/self-mod-unavailable.log`.
- **`hook-timeout-guard.sh`** allows the call, with an entry only in `hook-timeouts.log`, when the guarded hook file is missing or unreadable, and its own temp file and `cat` can fail the same way as any other script on a full disk. It is a wrapper around both guards, so it is one more place the guards can be skipped by anyone who can write to `.claude/hooks/` (which the write guard protects).
- **Bash write detection is partial.** It recognizes the common forms above, not every way a shell can write a file (`tee`, `sed -i`, `dd of=`, `install`, `ln -sf`, an interpreter one-liner such as `python -c`, an unspaced `>>`, a glob, `cd` then a relative `rm`, a second command after `&&`, `;`, `||` or a pipe). Only the key and state-directory names are scanned for in the whole command.
- **Not covered:** a recursive search by an MCP tool rooted above the state directory (only Grep is checked for that; Glob checks its start directory and pattern for the key and the state directory, not for containing it), an MCP shell tool that builds the path at run time or writes with a form the word split does not name (only the words of the command are tested, as for Bash), a server that resolves names its own way (symlinks, `~`, environment variables), `guard-blast-radius.sh` reading only the `command` field of an MCP call, and tools such as `apply_patch` whose input is not an object of paths, symlinks (a link in the checkout that points at the state directory), glob metacharacters (`?`, `[]`) inside a Read-class path, WebFetch, the LSP and Task tools, MCP tools whose names lack the `mcp__` prefix, and a Bash payload that is not valid JSON. The Bash path-detection also compares case-insensitively only for the protected-prefix list.
- **Where the wiring exists.** `guard-self-mod.sh` is registered in this repo's `.claude/settings.json`. `.claude-plugin/hooks/hooks.json` registers `yana-rt guard self-mod` with a narrower matcher (it does not list the MCP and file-named tools), and `.codex/hooks.json` does not register it; whether those registrations cover the same calls was not tested.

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
