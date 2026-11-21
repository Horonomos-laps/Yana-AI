# Reasoning effort (the "Reasoning" chip)

## Goal
The chip next to Act/Plan in the Yana app, greyed out since 1.0, becomes real: the person picks Low, Medium or High and the next turn runs with that much reasoning. It is offered only for a (provider, model) that is known to accept it.

## Why it was left out
`src/chat/gen_options.rs`: sending a reasoning parameter to a model that does not take it is an API error, so it stays off until it can be checked per model. This plan adds that check.

## Design
1. `ReasoningEffort { Low, Medium, High }` in `gen_options.rs`; `GenerationOptions.reasoning: Option<ReasoningEffort>`. Default none: every existing request stays byte for byte the same.
2. `reasoning_support(provider, model) -> bool`, one table in core, the only source of truth. v1:
   - OpenAI chat completions, models `o1` (not `o1-mini`, `o1-preview`), `o3*`, `o4*`, `gpt-5*` (not `*chat*`): body gets `reasoning_effort`.
   - Gemini `gemini-2.5-*`: `generationConfig.thinkingConfig.thinkingBudget` = 1024 / 8192 / 24576.
   - Everything else: unsupported. A request for it is refused with a clear message, never silently sent or dropped.
3. Headless stdin field `reasoning_effort` ("low" | "medium" | "high"). A wrong value or an unsupported model is an error event before any provider call.
4. `yana-rt reasoning --provider P --model M --json` prints `{"supported":bool,"levels":[...]}` so the app greys the chip by the same table, not its own copy.
5. App: the chip becomes a small menu (Off, Low, Medium, High), enabled only when the runtime has the command and says supported for the chosen model; the choice is sent as `reasoning_effort` on the next turn and remembered.

## Left out on purpose
- Anthropic: with thinking on and a tool call, the API needs the thinking block with its signature sent back on the next round. The headless history keeps text only, so turning it on would fail mid-turn. Needs its own change to the history first.
- Gemini 3 (`thinkingLevel`), Groq/Ollama/DeepSeek, custom endpoints: not checked per model yet.

## Verification
- Unit: each rule of the table, body shape per provider, nothing requested changes nothing, unsupported refused, bad value refused.
- End to end against the scripted server: the request body the server receives carries `reasoning_effort` for an `o3`-style model name and does not for a model that is not on the table.
- Not verifiable here: a real OpenAI or Gemini key. State it in the PR.
