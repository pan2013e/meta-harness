use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenizerFamily {
    Gpt,
    Gemini,
    Claude,
}

impl TokenizerFamily {
    pub fn for_model(model: Option<&str>) -> Self {
        let model = model.unwrap_or_default().to_ascii_lowercase();
        let model = model.rsplit('/').next().unwrap_or_default();
        if model.starts_with("gemini-") {
            Self::Gemini
        } else if model.starts_with("claude-") {
            Self::Claude
        } else {
            Self::Gpt
        }
    }

    pub fn estimate(self, text: &str) -> u64 {
        if text.is_empty() {
            return 0;
        }
        static GEMINI: LazyLock<Option<sentencepiece_rs::SentencePieceProcessor>> =
            LazyLock::new(|| {
                sentencepiece_rs::SentencePieceProcessor::from_serialized_model(include_bytes!(
                    "../resources/gemini/gemma3_cleaned_262144_v2.spiece.model"
                ))
                .ok()
            });
        static CLAUDE: LazyLock<tokenizers::Tokenizer> =
            LazyLock::new(claude_tokenizer::get_tokenizer);
        match self {
            Self::Gpt => None,
            // Use the embedded Gemini and Claude vocabularies as family-level estimates.
            Self::Gemini => GEMINI
                .as_ref()
                .and_then(|tokenizer| tokenizer.encode_to_ids(text).ok())
                .map(|ids| ids.len() as u64),
            Self::Claude => CLAUDE
                .encode(text, false)
                .ok()
                .map(|encoding| encoding.len() as u64),
        }
        .unwrap_or_else(|| estimate_tokens(text))
    }
}

pub fn estimate_tokens(text: &str) -> u64 {
    tiktoken_rs::o200k_base_singleton().count_ordinary(text) as u64
}

pub fn context_window_for_model(model: Option<&str>, fallback: u64) -> u64 {
    let model = model.unwrap_or_default().to_ascii_lowercase();
    if model
        .strip_prefix("gpt-6")
        .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with(['.', '-']))
    {
        1_000_000
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_model_families_and_counts_with_embedded_vocabularies() {
        assert_eq!(
            TokenizerFamily::for_model(Some("models/gemini-4-neon")),
            TokenizerFamily::Gemini
        );
        assert_eq!(
            TokenizerFamily::for_model(Some("claude-sonnet-5-5")),
            TokenizerFamily::Claude
        );
        assert_eq!(TokenizerFamily::Gemini.estimate("What is your name?"), 5);
        let text = "你好, que sera? 🧭";
        assert_eq!(
            TokenizerFamily::Claude.estimate(text),
            claude_tokenizer::count_tokens(text).unwrap() as u64
        );
        assert_eq!(
            TokenizerFamily::for_model(Some("unknown")).estimate(text),
            estimate_tokens(text)
        );
    }

    #[test]
    fn tokenizes_multilingual_text_and_uses_model_context_limits() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("Hello, world!"), 4);
        assert_eq!(estimate_tokens("你好"), 1);
        assert_eq!(
            context_window_for_model(Some("gpt-6.2-sol"), 200_000),
            1_000_000
        );
        assert_eq!(context_window_for_model(Some("gpt-60"), 200_000), 200_000);
    }
}
