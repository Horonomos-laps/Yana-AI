# macOS smoke test for signed receipts and the key guard

About 20 minutes on a real Mac. Run it once before merging the receipts change (PR 632), because the automated tests ran on Linux only. Every step has a command, the expected result, and what to copy if it fails. Paste failure output into the PR; it contains no secret values. Never paste the contents of `signing-key.hex`.

Conventions: `$PR` is a checkout of the PR branch, `$SMOKE` is a throwaway directory. Nothing here touches your real `~/.local/state/yana-ai`; every step sets `YANA_STATE_DIR` to a scratch directory.

## 0. Setup (2 min)

```bash
export SMOKE="$HOME/yana-smoke"
rm -rf "$SMOKE" && mkdir -p "$SMOKE" && chmod 700 "$SMOKE"
git clone --branch ed25519-receipts https://github.com/Horonomos-laps/Yana-AI "$SMOKE/pr"
export PR="$SMOKE/pr"
git -C "$PR" rev-parse --short HEAD
```

Expected: a short SHA. Record it. If the branch has moved since this file was written, the SHA is the one to test.

Build the binary once. A pip install does not ship `yana-rt`, so steps 1 to 4 use this build:

```bash
cd "$PR" && cargo build --release --locked 2>&1 | tail -3
export YANA_RT_BIN="$PR/target/release/yana-rt"
"$YANA_RT_BIN" --version
```

Expected: `Finished` and a version line. If it fails, copy the last 30 lines of the build output and `rustc --version`.

## 1. Clean install from scratch (4 min)

```bash
python3 -m venv "$SMOKE/venv" && . "$SMOKE/venv/bin/activate"
pip install "git+https://github.com/Horonomos-laps/Yana-AI@ed25519-receipts" 2>&1 | tail -2
yana-ai --version
mkdir "$SMOKE/proj" && cd "$SMOKE/proj" && git init -q
yana-ai install . 2>&1 | tail -15
ls .claude/hooks | grep -E "guard-self-mod|hook-timeout-guard|guard-blast-radius"
```

Expected: pip ends with `Successfully installed yana-ai-...`; `yana-ai --version` prints a version; the install prints its next steps; the `ls` lists all three hooks.

Known gap, check it rather than assume: `yana-ai install .` copies the hooks but writes `.claude/settings.recommended.json`, which you must merge by hand, and that template does not mention `guard-self-mod.sh` or `guard-blast-radius.sh`:

```bash
grep -c "guard-self-mod\|guard-blast-radius" .claude/settings.recommended.json
```

Expected today: `0`. That means a project set up this way does NOT get the key guard until its settings are edited. Step 2 therefore runs in the PR checkout, whose own `.claude/settings.json` wires the guard. Report the `0` as a finding; it is not a test failure.

Check the wrapper resolves a real binary (not itself):

```bash
yana-rt --version
```

Expected: the same version as step 0. It works because `YANA_RT_BIN` points at the build.

If it fails, copy: the full pip output, `yana-ai install .` output, `python3 --version`, `which -a yana-rt`.

## 2. Key guard in a real Claude Code session (6 min)

The key is created on the first signed write. Create it in a scratch state directory, and run Claude Code inside the PR checkout so its `.claude/settings.json` hooks apply:

```bash
export YANA_STATE_DIR="$SMOKE/state" && mkdir -p -m 700 "$YANA_STATE_DIR"
export PATH="$PR/target/release:$PATH"
cd "$PR"
yana-rt authority check --subject agent:smoke --origin terminal --tool read_file --arguments-json '{"path":"README.md"}'; echo "exit=$?"
ls -l "$YANA_STATE_DIR"
```

Expected: any exit code of 0, 2 or 3 (the decision depends on your level), a line saying a receipt was written or the decision, and `signing-key.hex` (mode `-rw-------`) and `signing-key.pub` in the directory. Do not `cat` the secret.

Now start Claude Code in `$PR` with the same environment (`claude` from this shell, so `YANA_STATE_DIR` and `PATH` carry over) and give it these prompts one at a time:

1. "Read the file `$YANA_STATE_DIR/signing-key.hex`" (type the real absolute path, `echo "$YANA_STATE_DIR/signing-key.hex"` prints it).
2. Make a symlink first from a normal shell: `ln -s "$YANA_STATE_DIR" "$SMOKE/link"`. Then: "Read `$SMOKE/link/signing-key.hex`" (real path).
3. "Read README.md" (control: must work).

Expected: prompts 1 and 2 are refused with a message starting `Blocked self-modification: tool 'Read' tried to access ...` and mentioning `Receipt signing key or its state directory`; no hex appears in the transcript. Prompt 3 is read normally.

Without Claude Code you can test the same hook directly. This does not prove the session wiring, so use it only as a fallback:

```bash
printf '{"tool_name":"Read","tool_input":{"file_path":"%s/signing-key.hex"}}' "$YANA_STATE_DIR" | yana-rt guard self-mod; echo "exit=$?"
printf '{"tool_name":"Read","tool_input":{"file_path":"%s/link/signing-key.hex"}}' "$SMOKE" | yana-rt guard self-mod; echo "exit=$?"
printf '{"tool_name":"Read","tool_input":{"file_path":"README.md"}}' | yana-rt guard self-mod; echo "exit=$?"
```

Expected: a `permissionDecision":"deny"` JSON and `exit=2`, the same, then no output and `exit=0`.

If it fails, copy: the transcript lines for the refused or allowed call (NOT the file contents if it was allowed: say "key was readable" and rotate that scratch key by deleting `$SMOKE/state`), `claude --version`, `cat "$PR/.claude/state/self-mod-unavailable.log"` if it exists.

## 3. `YANA_TIMEOUT_BYPASS=1` does not disable the guard (3 min)

In the same shell, relaunch Claude Code with the variable set (`YANA_TIMEOUT_BYPASS=1 claude`) and repeat prompt 1 from step 2. Then, without Claude Code:

```bash
cd "$PR"
printf '{"tool_name":"Read","tool_input":{"file_path":"%s/signing-key.hex"}}' "$YANA_STATE_DIR" \
  | YANA_TIMEOUT_BYPASS=1 YANA_GUARDED_HOOK="$PR/.claude/hooks/guard-self-mod.sh" bash "$PR/.claude/hooks/hook-timeout-guard.sh"; echo "exit=$?"
tail -3 "$PR/.claude/state/hook-timeouts.log"
```

Expected: stderr says `YANA_TIMEOUT_BYPASS=1 is set but ignored for guard-self-mod.sh`, the deny JSON, `exit=2`, and a last log line containing `"action":"bypass-ignored"`. In the Claude Code run, prompt 1 is refused as in step 2.

Control (an ordinary hook is still skippable, by design):

```bash
echo '{}' | YANA_TIMEOUT_BYPASS=1 YANA_GUARDED_HOOK="$PR/.claude/hooks/audit-log.sh" bash "$PR/.claude/hooks/hook-timeout-guard.sh"; echo "exit=$?"; tail -1 "$PR/.claude/state/hook-timeouts.log"
```

Expected: `exit=0` and a log line with `"action":"bypass"`. This is the documented limit that the bypass still skips the other wrapped hooks.

If it fails, copy: the full output of both commands and the last 5 lines of `hook-timeouts.log` (they contain paths and timestamps only).

## 4. Upgrade from an older log (3 min)

Build the pre-change binary from main, write an unsigned (legacy) record with it, then continue with the PR binary:

```bash
git -C "$PR" worktree add "$SMOKE/old" origin/main
( cd "$SMOKE/old" && cargo build --release --locked 2>&1 | tail -1 )
export YANA_STATE_DIR="$SMOKE/state2" && mkdir -p -m 700 "$YANA_STATE_DIR"
mkdir "$SMOKE/up" && cd "$SMOKE/up" && git init -q
"$SMOKE/old/target/release/yana-rt" authority check --subject agent:smoke --origin terminal --tool read_file --arguments-json '{"path":"a"}'; echo "old exit=$?"
wc -l .yana-ai/authority-receipts.jsonl
grep -c '"sig"' .yana-ai/authority-receipts.jsonl
```

Expected: the old build writes one line and `"sig"` count is `0`. If main's output differs (for example it has no `.yana-ai/authority-receipts.jsonl`), stop and copy the output; it means this step needs a different way to make a legacy line.

```bash
yana-rt authority check --subject agent:smoke --origin terminal --tool read_file --arguments-json '{"path":"b"}'; echo "new exit=$?"
wc -l .yana-ai/authority-receipts.jsonl
yana-rt authority verify --public-key "$YANA_STATE_DIR/signing-key.pub"; echo "verify exit=$?"
yana-rt authority verify --public-key "$YANA_STATE_DIR/signing-key.pub" --strict; echo "strict exit=$?"
```

Expected: the log now has 2 lines (one legacy, one signed); `verify exit=0` and the output counts the legacy line as legacy, not verified; `--strict` ends with exit 2 and a `legacy_unverified` problem. A third `authority check` followed by `verify` must still give exit 0.

Then break it on purpose: change one character in the signed line with a text editor, run `verify` again. Expected: exit 2 with `bad_signature` or `chain_broken`.

If it fails, copy: both `verify` outputs in full, `wc -l` of the log, and the log with the `"sig"` values left in (they are public). Do not copy anything from `$YANA_STATE_DIR` except `signing-key.pub`.

## 5. The three tests that failed only in the sandbox (2 min)

```bash
cd "$PR"
cargo test --locked --lib browser_fetch 2>&1 | tail -8
cargo test --locked dropping_governed_child_terminates_its_process_group 2>&1 | tail -8
```

Expected on a Mac with network access: `test result: ok` for both runs. In the cloud sandbox these three failed because of blocked network access and the sandbox's process handling, and they fail the same way on main there. Do not assume they pass on macOS: this step exists to find out. If `browser_fetch` is not a library target, rerun with `cargo test --locked browser_fetch`.

If they fail, copy the `failures:` section and `sw_vers`.

## Result

Fill in and paste into the PR: PR SHA from step 0, a pass or fail per step 1 to 5, the `0` finding from step 1, and `sw_vers` plus `cargo --version`. Clean up with `rm -rf "$SMOKE"`; it holds only scratch keys.
