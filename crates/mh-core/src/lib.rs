mod access;
mod chat_image;
pub mod config;
pub mod dag;
pub mod dependency_cache;
pub mod domain;
pub mod error;
pub mod mention;
pub mod native_import;
pub mod outbound_proxy;
pub mod paths;
pub mod process;
mod request;
pub use request::{RequestCaller, RequestTurnView, RequestTurns};
pub mod scoped_file;
pub mod skills;
pub mod tokens;
pub mod trajectory_activity;
pub mod whiteboard;

pub use access::{AccessScopeSpec, EffectiveAccessScope, ScopeViolation};
pub use chat_image::{
    ChatAttachment, ChatAttachmentInput, ChatImage, ChatImageInput, MAX_ATTACHMENT_BYTES,
    MAX_CHAT_ATTACHMENTS, MAX_CHAT_IMAGES, MAX_CHAT_REQUEST_BYTES, MAX_IMAGE_BYTES,
    MAX_TOTAL_ATTACHMENT_BYTES,
};
pub use config::*;
pub use dag::WaitForGraph;
pub use domain::*;
pub use error::CoreError;
pub use mention::{
    ParsedMentionTarget, ParsedMentions, UserMentionRouting, parse_mentions, parse_slash_tokens,
    parse_user_mentions,
};
pub use paths::{
    AppPaths, expand_user_path, is_path_within, normalize_cow_seed_dirs, normalize_for_create,
    normalize_path,
};
pub use skills::*;
pub use tokens::{TokenizerFamily, context_window_for_model, estimate_tokens};
pub use whiteboard::*;
mod questions;
pub use questions::{Question, QuestionAction, QuestionField, QuestionFieldKind, QuestionResponse};
mod text;
pub use text::first_sentence;

pub mod job_schedule;
pub mod sketchboard_plan;

pub fn truncate_str(s: &str, max_chars: usize) -> String {
    s.char_indices()
        .nth(max_chars)
        .map_or_else(|| s.to_owned(), |(end, _)| format!("{}...", &s[..end]))
}
