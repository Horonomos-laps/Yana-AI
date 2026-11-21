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

## Claude (added after reading Anthropic's effort and thinking pages)
- Models that take `output_config.effort`: Opus and Sonnet from 4.6, Haiku from 5, and every 5.x or later model of any family. Levels Low, Medium, High, Max. Max exists only here.
- Body: `thinking: {"type":"adaptive"}` and `output_config: {"effort": ...}`. A non-default `temperature` is a 400 with thinking on for newer models, so it is dropped; `max_tokens` goes to 16000 unless the person set one, because thinking counts toward it.
- The earlier worry about thinking blocks in tool rounds turned out to be a quality issue, not an error: the docs do not name omitting them as one, and the stream parser already ignores `thinking` and `signature` deltas. Keeping them is still better for quality and is left for later.

## Left out on purpose
- Gemini 3 (`thinkingLevel`), Groq, DeepSeek, custom endpoints: not checked per model yet.
- Local models (Ollama, LM Studio, llama.cpp): Ollama's native API takes `think` and `/api/show` says whether a model does, but yana-rt talks to Ollama through its OpenAI-compatible endpoint, where the field is not documented. Needs a real Ollama with a thinking model to check before any code.
- Anthropic models below the list above (4.5 and earlier, 3.x): they use `budget_tokens`, which newer models reject, and need the thinking blocks kept; not done.

## Verification
- Unit: each rule of the table, body shape per provider, nothing requested changes nothing, unsupported refused, bad value refused.
- End to end against the scripted server: the request body the server receives carries `reasoning_effort` for an `o3`-style model name and does not for a model that is not on the table.
- Not verifiable here: a real OpenAI or Gemini key. State it in the PR.
