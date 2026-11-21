//! Per-turn generation settings the IDE can ask for: the reply's token limit and the sampling temperature.
//!
//! `yana-rt chat --headless` is one process per turn, so the validated values live in a process-wide slot that the
//! provider request builders read. That keeps the `ChatProvider` trait (about twenty implementors) unchanged. The
//! interactive terminal never sets the slot, so its requests are byte-for-byte what they were.
//!
//! Reasoning effort is deliberately not here: whether and how a model accepts it differs per provider and model, and
//! sending it to one that does not is an API error. It stays "not available yet" until it can be checked per model.

use serde_json::Value;
use std::sync::OnceLock;

/// Upper bound the IDE may request. Providers cap lower on their own; this only rejects absurd values early.
pub const MAX_ALLOWED_TOKENS: u32 = 32_000;
/// Highest temperature any supported provider accepts (OpenAI-compatible APIs go to 2.0).
pub const MAX_TEMPERATURE: f64 = 2.0;
/// Anthropic accepts 0.0 to 1.0 only; a higher request is capped here instead of failing the whole turn.
const ANTHROPIC_MAX_TEMPERATURE: f64 = 1.0;

/// How much the model should reason before it answers. Asked by name from the IDE; only sent to a model that is
/// known to accept it (`reasoning_supported`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReasoningEffort {
    Low,
    Medium,
    High,
    /// Only Claude has a level above High.
    Max,
}

/// Gemini 2.5 thinking budgets in tokens, inside every 2.5 model's allowed range (Pro 128 to 32768, Flash 0 to 24576).
const GEMINI_BUDGET_LOW: u32 = 1024;
const GEMINI_BUDGET_MEDIUM: u32 = 8192;
const GEMINI_BUDGET_HIGH: u32 = 24_576;

impl ReasoningEffort {
    pub fn parse(name: &str) -> Result<Self, String> {
        match name {
            "low" => Ok(Self::Low),
            "medium" => Ok(Self::Medium),
            "high" => Ok(Self::High),
            "max" => Ok(Self::Max),
            _ => Err("reasoning_effort must be \"low\", \"medium\", \"high\" or \"max\"".to_string()),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Max => "max",
        }
    }

    fn gemini_budget(self) -> u32 {
        match self {
            Self::Low => GEMINI_BUDGET_LOW,
            Self::Medium => GEMINI_BUDGET_MEDIUM,
            // Gemini has no level above High, so `reasoning_levels` never offers Max there.
            Self::High | Self::Max => GEMINI_BUDGET_HIGH,
        }
    }
}

/// Thinking counts toward `max_tokens`, so the default 4096 would let a high effort eat the whole answer.
const REASONING_MAX_TOKENS: u32 = 16_000;

/// Claude models that take `output_config.effort`, from Anthropic's effort page: Opus and Sonnet from 4.6, Haiku from
/// 5, and every 5.x or later model of any family (Fable, Mythos included). Ids look like `claude-opus-5-5` with an
/// optional date after; the older `claude-3-7-sonnet` shape and 4.5 and below are not listed there.
fn claude_takes_effort(model: &str) -> bool {
    let mut parts = model.strip_prefix("claude-").unwrap_or("").split('-');
    let family = parts.next().unwrap_or_default();
    let major: u32 = parts.next().and_then(|part| part.parse().ok()).unwrap_or(0);
    // The minor version is a short number; an 8 digit date there is not a minor version.
    let minor: u32 = parts.next().filter(|part| part.len() <= 2).and_then(|part| part.parse().ok()).unwrap_or(0);
    if !["opus", "sonnet", "haiku", "fable", "mythos"].contains(&family) {
        return false;
    }
    major >= 5 || (major == 4 && minor >= 6 && ["opus", "sonnet"].contains(&family))
}

/// The one table of which (provider, model) take a reasoning setting. A model that is not named here gets nothing
/// and a request for it is refused, because sending the parameter to a model that does not take it fails the turn.
pub fn reasoning_supported(provider: &str, model: &str) -> bool {
    !reasoning_levels(provider, model).is_empty()
}

/// The levels a (provider, model) accepts, empty when it takes none. Only Claude has Max.
pub fn reasoning_levels(provider: &str, model: &str) -> Vec<ReasoningEffort> {
    use ReasoningEffort::{High, Low, Max, Medium};
    let model = model.strip_prefix("models/").unwrap_or(model);
    let listed = match provider {
        "anthropic" => return if claude_takes_effort(model) { vec![Low, Medium, High, Max] } else { Vec::new() },
        _ => base_supported(provider, model),
    };
    if listed { vec![Low, Medium, High] } else { Vec::new() }
}

fn base_supported(provider: &str, model: &str) -> bool {
    match provider {
        "openai" => {
            let o_series = ["o1", "o3", "o4"].iter().any(|prefix| model == *prefix || model.starts_with(&format!("{prefix}-")));
            // The first o1 releases do not take the parameter.
            let early_o1 = model.starts_with("o1-mini") || model.starts_with("o1-preview");
            let gpt5 = model.starts_with("gpt-5") && !model.contains("chat");
            (o_series && !early_o1) || gpt5
        }
        "gemini" => model.starts_with("gemini-2.5-"),
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GenerationOptions {
    pub max_tokens: Option<u32>,
    pub temperature: Option<f64>,
    pub reasoning: Option<ReasoningEffort>,
}

impl GenerationOptions {
    pub fn with_reasoning(mut self, reasoning: Option<ReasoningEffort>) -> Self {
        self.reasoning = reasoning;
        self
    }

    /// Validates what arrived in the stdin JSON. A wrong value is an error, never silently replaced by a default.
    pub fn parse(max_tokens: Option<i64>, temperature: Option<f64>) -> Result<Self, String> {
        let max_tokens = match max_tokens {
            None => None,
            Some(n) if (1..=i64::from(MAX_ALLOWED_TOKENS)).contains(&n) => Some(n as u32),
            Some(_) => return Err(format!("max_tokens must be a whole number from 1 to {MAX_ALLOWED_TOKENS}")),
        };
        let temperature = match temperature {
            None => None,
            Some(t) if t.is_finite() && (0.0..=MAX_TEMPERATURE).contains(&t) => Some(t),
            Some(_) => return Err(format!("temperature must be a number from 0 to {MAX_TEMPERATURE}")),
        };
        Ok(Self { max_tokens, temperature, reasoning: None })
    }
}

static ACTIVE: OnceLock<GenerationOptions> = OnceLock::new();

/// Sets the options for this process. Only the first call counts (one headless process runs one turn).
pub fn set_active(options: GenerationOptions) {
    let _ = ACTIVE.set(options);
}

pub fn active() -> GenerationOptions {
    ACTIVE.get().copied().unwrap_or_default()
}

/// Round to 2 decimals so the request body stays readable and the f64 to JSON conversion is stable.
fn temperature_json(value: f64) -> Value {
    serde_json::json!((value * 100.0).round() / 100.0)
}

/// Anthropic Messages API body: `max_tokens` is always present (the API requires it), `temperature` only when asked.
pub fn apply_anthropic(body: &mut Value, options: GenerationOptions) {
    if let Some(max_tokens) = options.max_tokens {
        body["max_tokens"] = serde_json::json!(max_tokens);
    }
    if let Some(temperature) = options.temperature {
        body["temperature"] = temperature_json(temperature.min(ANTHROPIC_MAX_TEMPERATURE));
    }
}

/// OpenAI-compatible chat completions body (also Ollama, Groq, and the custom endpoint).
pub fn apply_openai_compat(body: &mut Value, options: GenerationOptions) {
    if let Some(max_tokens) = options.max_tokens {
        body["max_tokens"] = serde_json::json!(max_tokens);
    }
    if let Some(temperature) = options.temperature {
        body["temperature"] = temperature_json(temperature);
    }
}

/// Gemini `generationConfig` object.
pub fn apply_gemini(config: &mut Value, options: GenerationOptions) {
    if let Some(max_tokens) = options.max_tokens {
        config["maxOutputTokens"] = serde_json::json!(max_tokens);
    }
    if let Some(temperature) = options.temperature {
        config["temperature"] = temperature_json(temperature);
    }
}

/// What `yana-rt reasoning` prints: the app greys its chip by this answer, so it has no table of its own to drift.
pub fn reasoning_report(provider: &str, model: &str) -> Value {
    let levels: Vec<&str> = reasoning_levels(provider, model).into_iter().map(ReasoningEffort::name).collect();
    serde_json::json!({ "provider": provider, "model": model, "supported": !levels.is_empty(), "levels": levels })
}

pub fn cmd_reasoning(provider: &str, model: &str, json: bool) -> i32 {
    let report = reasoning_report(provider, model);
    if json {
        println!("{report}");
    } else if report["supported"] == true {
        println!("{provider} {model}: reasoning levels {}", report["levels"]);
    } else {
        println!("{provider} {model}: reasoning is not available");
    }
    0
}

/// OpenAI chat completions only: `reasoning_effort` for a model on the table. Other OpenAI-compatible providers
/// (Ollama, Groq, a custom endpoint) never get it, whatever the model is called.
pub fn apply_reasoning_openai(body: &mut Value, provider: &str, options: GenerationOptions) {
    let Some(effort) = options.reasoning else { return };
    let model = body["model"].as_str().unwrap_or_default().to_string();
    if reasoning_levels(provider, &model).contains(&effort) {
        body["reasoning_effort"] = serde_json::json!(effort.name());
    }
}

/// Gemini 2.5 `generationConfig.thinkingConfig.thinkingBudget`.
pub fn apply_reasoning_gemini(config: &mut Value, model: &str, options: GenerationOptions) {
    let Some(effort) = options.reasoning else { return };
    if reasoning_levels("gemini", model).contains(&effort) {
        config["thinkingConfig"] = serde_json::json!({ "thinkingBudget": effort.gemini_budget() });
    }
}

/// Claude Messages API: adaptive thinking plus `output_config.effort`, for the models on Anthropic's effort page.
/// A non-default `temperature` is refused with thinking on, so it is dropped, and `max_tokens` is raised unless the
/// person set one, because thinking counts toward it.
pub fn apply_reasoning_anthropic(body: &mut Value, options: GenerationOptions) {
    let Some(effort) = options.reasoning else { return };
    let model = body["model"].as_str().unwrap_or_default().to_string();
    if !reasoning_levels("anthropic", &model).contains(&effort) {
        return;
    }
    body["thinking"] = serde_json::json!({ "type": "adaptive" });
    body["output_config"] = serde_json::json!({ "effort": effort.name() });
    if let Some(object) = body.as_object_mut() {
        object.remove("temperature");
    }
    if options.max_tokens.is_none() {
        body["max_tokens"] = serde_json::json!(REASONING_MAX_TOKENS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn nothing_requested_changes_nothing() {
        let mut anthropic = json!({"max_tokens": 4096});
        let mut openai = json!({"model": "m"});
        let mut gemini = json!({"maxOutputTokens": 2048});
        apply_anthropic(&mut anthropic, GenerationOptions::default());
        apply_openai_compat(&mut openai, GenerationOptions::default());
        apply_gemini(&mut gemini, GenerationOptions::default());
        assert_eq!(anthropic, json!({"max_tokens": 4096}));
        assert_eq!(openai, json!({"model": "m"}));
        assert_eq!(gemini, json!({"maxOutputTokens": 2048}));
    }

    #[test]
    fn requested_values_reach_every_provider_shape() {
        let options = GenerationOptions::parse(Some(1500), Some(0.3)).unwrap();
        let mut anthropic = json!({"max_tokens": 4096});
        let mut openai = json!({});
        let mut gemini = json!({"maxOutputTokens": 2048});
        apply_anthropic(&mut anthropic, options);
        apply_openai_compat(&mut openai, options);
        apply_gemini(&mut gemini, options);
        assert_eq!(anthropic, json!({"max_tokens": 1500, "temperature": 0.3}));
        assert_eq!(openai, json!({"max_tokens": 1500, "temperature": 0.3}));
        assert_eq!(gemini, json!({"maxOutputTokens": 1500, "temperature": 0.3}));
    }

    #[test]
    fn anthropic_caps_temperature_at_one_while_others_keep_it() {
        let options = GenerationOptions::parse(None, Some(1.8)).unwrap();
        let mut anthropic = json!({});
        let mut openai = json!({});
        apply_anthropic(&mut anthropic, options);
        apply_openai_compat(&mut openai, options);
        assert_eq!(anthropic["temperature"], json!(1.0));
        assert_eq!(openai["temperature"], json!(1.8));
    }

    #[test]
    fn zero_temperature_is_a_real_value_not_unset() {
        let options = GenerationOptions::parse(None, Some(0.0)).unwrap();
        let mut body = json!({});
        apply_openai_compat(&mut body, options);
        assert_eq!(body["temperature"], json!(0.0));
    }

    #[test]
    fn bad_values_are_refused_not_replaced() {
        for bad in [0, -1, 32_001, i64::MAX] {
            assert!(GenerationOptions::parse(Some(bad), None).is_err(), "max_tokens {bad}");
        }
        for bad in [-0.1, 2.01, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(GenerationOptions::parse(None, Some(bad)).is_err(), "temperature {bad}");
        }
        assert!(GenerationOptions::parse(Some(1), Some(0.0)).is_ok());
        assert!(GenerationOptions::parse(Some(32_000), Some(2.0)).is_ok());
    }

    #[test]
    fn reasoning_levels_are_read_by_name_and_a_wrong_name_is_refused() {
        assert_eq!(ReasoningEffort::parse("low"), Ok(ReasoningEffort::Low));
        assert_eq!(ReasoningEffort::parse("medium"), Ok(ReasoningEffort::Medium));
        assert_eq!(ReasoningEffort::parse("high"), Ok(ReasoningEffort::High));
        assert_eq!(ReasoningEffort::parse("max"), Ok(ReasoningEffort::Max));
        for bad in ["", "LOW", "MAX", "off", "1", " low", "xhigh"] {
            assert!(ReasoningEffort::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn claude_models_that_take_an_effort_level() {
        for model in [
            "claude-opus-5-5",
            "claude-sonnet-5-5",
            "claude-haiku-5-5",
            "claude-fable-5-2",
            "claude-opus-4-6",
            "claude-opus-4-8",
            "claude-sonnet-4-6",
            "claude-opus-5-5-20260301",
        ] {
            assert!(reasoning_supported("anthropic", model), "{model}");
        }
        for model in [
            "claude-sonnet-4-5",
            "claude-opus-4-5",
            "claude-haiku-4-5",
            "claude-3-7-sonnet-latest",
            "claude-opus-4-1",
            "claude",
            "",
        ] {
            assert!(!reasoning_supported("anthropic", model), "{model}");
        }
    }

    #[test]
    fn max_is_offered_only_where_the_provider_has_it() {
        assert!(reasoning_levels("anthropic", "claude-opus-5-5").contains(&ReasoningEffort::Max));
        assert!(!reasoning_levels("openai", "o3").contains(&ReasoningEffort::Max));
        assert!(!reasoning_levels("gemini", "gemini-2.5-pro").contains(&ReasoningEffort::Max));
        assert!(reasoning_levels("anthropic", "claude-sonnet-4-5").is_empty());
    }

    #[test]
    fn claude_gets_adaptive_thinking_and_an_effort_and_loses_its_temperature() {
        let mut body = json!({"model": "claude-opus-5-5", "max_tokens": 4096, "temperature": 0.4});
        apply_reasoning_anthropic(&mut body, GenerationOptions::default().with_reasoning(Some(ReasoningEffort::Max)));
        assert_eq!(body["thinking"], json!({"type": "adaptive"}));
        assert_eq!(body["output_config"], json!({"effort": "max"}));
        assert!(body.get("temperature").is_none(), "a non-default temperature is refused with thinking on");
        assert_eq!(body["max_tokens"], json!(REASONING_MAX_TOKENS), "thinking counts toward max_tokens");
    }

    #[test]
    fn claude_keeps_a_max_tokens_the_person_set() {
        let options = GenerationOptions::parse(Some(2000), None).unwrap().with_reasoning(Some(ReasoningEffort::High));
        let mut body = json!({"model": "claude-sonnet-5-5", "max_tokens": 2000});
        apply_reasoning_anthropic(&mut body, options);
        assert_eq!(body["max_tokens"], json!(2000));
    }

    #[test]
    fn claude_is_untouched_without_a_request_or_on_an_unlisted_model() {
        let mut plain = json!({"model": "claude-opus-5-5", "temperature": 0.4});
        apply_reasoning_anthropic(&mut plain, GenerationOptions::default());
        assert_eq!(plain, json!({"model": "claude-opus-5-5", "temperature": 0.4}));
        let mut old = json!({"model": "claude-sonnet-4-5", "temperature": 0.4});
        apply_reasoning_anthropic(&mut old, GenerationOptions::default().with_reasoning(Some(ReasoningEffort::High)));
        assert_eq!(old, json!({"model": "claude-sonnet-4-5", "temperature": 0.4}));
    }

    #[test]
    fn only_the_checked_models_are_offered_reasoning() {
        for (provider, model) in [
            ("openai", "o3"),
            ("openai", "o3-mini"),
            ("openai", "o4-mini"),
            ("openai", "o1"),
            ("openai", "gpt-5"),
            ("openai", "gpt-5-mini"),
            ("gemini", "gemini-2.5-pro"),
            ("gemini", "gemini-2.5-flash"),
            ("gemini", "models/gemini-2.5-flash"),
        ] {
            assert!(reasoning_supported(provider, model), "{provider} {model}");
        }
        for (provider, model) in [
            ("openai", "gpt-4o"),
            ("openai", "gpt-4.1"),
            ("openai", "o1-mini"),
            ("openai", "o1-preview"),
            ("openai", "gpt-5-chat-latest"),
            ("gemini", "gemini-2.0-flash"),
            ("gemini", "gemini-1.5-pro"),
            ("anthropic", "claude-sonnet-4-5"),
            ("ollama", "o3"),
            ("groq", "o3"),
            ("custom", "gpt-5"),
            ("openai", ""),
        ] {
            assert!(!reasoning_supported(provider, model), "{provider} {model}");
        }
    }

    #[test]
    fn openai_gets_reasoning_effort_only_for_a_checked_model() {
        let options = GenerationOptions::default().with_reasoning(Some(ReasoningEffort::High));
        let mut reasoning_model = json!({"model": "o3"});
        let mut plain_model = json!({"model": "gpt-4o"});
        let mut other_provider = json!({"model": "o3"});
        apply_reasoning_openai(&mut reasoning_model, "openai", options);
        apply_reasoning_openai(&mut plain_model, "openai", options);
        apply_reasoning_openai(&mut other_provider, "ollama", options);
        assert_eq!(reasoning_model, json!({"model": "o3", "reasoning_effort": "high"}));
        assert_eq!(plain_model, json!({"model": "gpt-4o"}));
        assert_eq!(other_provider, json!({"model": "o3"}));
    }

    #[test]
    fn gemini_gets_a_thinking_budget_for_each_level() {
        for (level, budget) in [
            (ReasoningEffort::Low, 1024),
            (ReasoningEffort::Medium, 8192),
            (ReasoningEffort::High, 24_576),
        ] {
            let mut config = json!({"maxOutputTokens": 2048});
            apply_reasoning_gemini(&mut config, "gemini-2.5-flash", GenerationOptions::default().with_reasoning(Some(level)));
            assert_eq!(config["thinkingConfig"]["thinkingBudget"], json!(budget));
            assert_eq!(config["maxOutputTokens"], json!(2048), "other settings are untouched");
        }
        let mut old_model = json!({});
        apply_reasoning_gemini(&mut old_model, "gemini-2.0-flash", GenerationOptions::default().with_reasoning(Some(ReasoningEffort::High)));
        assert_eq!(old_model, json!({}), "an unchecked model gets nothing");
    }

    #[test]
    fn the_report_names_the_levels_only_for_a_supported_model() {
        let yes = reasoning_report("openai", "o3");
        assert_eq!(yes["supported"], json!(true));
        assert_eq!(yes["levels"], json!(["low", "medium", "high"]));
        let no = reasoning_report("anthropic", "claude-sonnet-4-5");
        assert_eq!(no["supported"], json!(false));
        assert_eq!(no["levels"], json!([]));
    }

    #[test]
    fn no_reasoning_requested_changes_no_body() {
        let options = GenerationOptions::default();
        let mut openai = json!({"model": "o3"});
        let mut gemini = json!({});
        apply_reasoning_openai(&mut openai, "openai", options);
        apply_reasoning_gemini(&mut gemini, "gemini-2.5-pro", options);
        assert_eq!(openai, json!({"model": "o3"}));
        assert_eq!(gemini, json!({}));
    }

    #[test]
    fn the_process_slot_defaults_to_nothing_requested() {
        // Other tests never call `set_active`, so this process keeps the default.
        assert_eq!(active(), GenerationOptions::default());
    }
}
