use mh_core::{ChatMessage, MessageKind, SenderKind};

const GROUP_CHAT_BODY_BUDGET: usize = 6_000;
const GROUP_CHAT_LATEST_LIMIT: usize = 3_000;
const GROUP_CHAT_MESSAGE_LIMIT: usize = 800;
const MIN_EXCERPT: usize = 200;

pub(super) fn format_group_chat_updates(
    title: &str,
    handle: &str,
    messages: &[ChatMessage],
) -> (String, String) {
    if messages.is_empty() {
        return (String::new(), String::new());
    }

    let entries: Vec<_> = messages
        .iter()
        .filter_map(|message| {
            let body = message_context_text(message);
            (!body.trim().is_empty()).then_some((message, body))
        })
        .collect();
    if entries.is_empty() {
        return (String::new(), String::new());
    }
    let latest_handoff = entries.iter().rposition(|(message, _)| {
        message.sender_id != handle
            && matches!(message.kind, MessageKind::Text | MessageKind::ConsultThread)
            && message.metadata["cancelled"] != true
            && message.metadata["consult_status"] != "Cancelled"
            && (!message.content.trim().is_empty()
                || message.metadata["attachments"]
                    .as_array()
                    .is_some_and(|attachments| !attachments.is_empty()))
    });
    let lengths: Vec<_> = entries
        .iter()
        .map(|(_, body)| body.chars().count())
        .collect();
    let capped: Vec<_> = lengths
        .iter()
        .enumerate()
        .map(|(index, &length)| {
            length.min(if Some(index) == latest_handoff {
                GROUP_CHAT_LATEST_LIMIT
            } else {
                GROUP_CHAT_MESSAGE_LIMIT
            })
        })
        .collect();
    let omission = |count, before_seq| {
        format!(
            "  {count} earlier messages omitted — chat_read_messages(before_seq={before_seq})\n"
        )
    };
    let mut remaining = GROUP_CHAT_BODY_BUDGET;
    if capped.iter().sum::<usize>() > remaining {
        let max_seq = entries
            .iter()
            .map(|(message, _)| message.seq)
            .max()
            .unwrap_or_default();
        remaining -= omission(entries.len(), max_seq.saturating_add(1))
            .chars()
            .count();
    }
    let mut shown = vec![0; entries.len()];
    if let Some(index) = latest_handoff {
        shown[index] = capped[index];
        remaining -= shown[index];
    }
    for (index, &limit) in capped.iter().enumerate().rev() {
        if Some(index) != latest_handoff {
            if remaining < MIN_EXCERPT.min(limit) {
                break;
            }
            shown[index] = remaining.min(limit);
            remaining -= shown[index];
        }
    }
    let mut updates =
        format!("<group_chat_updates session=\"{title}\" your_handle=\"@{handle}\">\n");
    let omitted = shown.iter().filter(|&&length| length == 0).count();
    if let Some(index) = shown.iter().rposition(|&length| length == 0) {
        updates.push_str(&omission(omitted, entries[index].0.seq.saturating_add(1)));
    }
    let mut overhead = updates.clone();
    for ((message, body), (shown_chars, total_chars)) in
        entries.into_iter().zip(shown.into_iter().zip(lengths))
    {
        if shown_chars == 0 {
            continue;
        }
        let prefix = format!(
            "  <msg seq=\"{}\" from=\"{}\" kind=\"{}\">",
            message.seq,
            message.sender_id,
            message.kind.as_str()
        );
        updates.push_str(&prefix);
        overhead.push_str(&prefix);

        let (body, hint) = match body.char_indices().nth(shown_chars) {
            Some((end, _)) => {
                let before_seq = message.seq.saturating_add(1);
                let trajectory = message.turn_id.as_ref().map_or_else(String::new, |id| {
                    format!(" or trajectory_read(turn_id=\"{id}\")")
                });
                (
                    &body[..end],
                    format!(
                        "\n[truncated {shown_chars}/{total_chars} chars — call chat_read_messages(before_seq={before_seq}){trajectory} for full text]"
                    ),
                )
            }
            None => (body.as_ref(), String::new()),
        };
        updates.push_str(body);
        if message.sender_kind == SenderKind::System {
            overhead.push_str(body);
        }
        for output in [&mut updates, &mut overhead] {
            output.push_str(&hint);
            output.push_str("</msg>\n");
        }
    }
    updates.push_str("</group_chat_updates>\n");
    overhead.push_str("</group_chat_updates>\n");
    (updates, overhead)
}

pub(super) fn message_context_text(message: &ChatMessage) -> std::borrow::Cow<'_, str> {
    if message.kind == MessageKind::UserQuestion {
        if let Some(answer) = message.metadata.get("answer") {
            return format!("{}\nUser answered: {answer}", message.content).into();
        }
        match message.metadata["question_state"].as_str() {
            Some("decline") => {
                return format!("{}\nUser declined to answer.", message.content).into();
            }
            Some("cancel") => return format!("{}\nQuestion cancelled.", message.content).into(),
            _ => {}
        }
    }
    if let Some(attachments) = message.metadata["attachments"].as_array() {
        use std::fmt::Write as _;
        let mut text = message.content.clone();
        for attachment in attachments {
            let _ = write!(
                text,
                "\nAttachment {} ({} bytes, {}, attachment_read id {})",
                attachment["filename"],
                attachment["size_bytes"],
                attachment["mime_type"],
                attachment["id"],
            );
        }
        return text.into();
    }
    if message.content.trim().is_empty()
        && let Some(images) = message.metadata["images"].as_array()
        && !images.is_empty()
    {
        let suffix = if images.len() == 1 { "" } else { "s" };
        return format!("Shared {} image{suffix}.", images.len()).into();
    }
    condense_reply_quotes(&message.content)
}

// Characters of a replied-to message that agents receive. The chat keeps the
// longer excerpt, and agents can read the whole message with chat_read_messages.
const REPLY_QUOTE_CHARS: usize = 150;

fn reply_quote_source(line: &str) -> Option<&str> {
    let source = line.strip_prefix("> ")?.trim_end();
    let (handle, seq) = source.strip_prefix('@')?.split_once(" · #")?;
    (!handle.is_empty()
        && handle
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && !seq.is_empty()
        && seq.chars().all(|c| c.is_ascii_digit()))
    .then_some(seq)
}

/// Shorten composer Reply quotes (`> @handle · #seq` followed by quoted lines)
/// for agent context. Other quotes, such as selected text, stay intact.
pub(super) fn condense_reply_quotes(content: &str) -> std::borrow::Cow<'_, str> {
    if !content
        .lines()
        .any(|line| reply_quote_source(line).is_some())
    {
        return content.into();
    }
    let mut out = Vec::new();
    let mut lines = content.lines().peekable();
    while let Some(line) = lines.next() {
        let Some(seq) = reply_quote_source(line) else {
            out.push(line.to_string());
            continue;
        };
        out.push(line.trim_end().to_string());
        let mut quoted = Vec::new();
        while let Some(next) = lines.next_if(|next| next.starts_with('>')) {
            let text = next.strip_prefix('>').unwrap_or(next).trim();
            if !text.is_empty() {
                quoted.push(text);
            }
        }
        let text = quoted.join(" ");
        let text = text.strip_suffix('…').unwrap_or(&text);
        if text.chars().count() > REPLY_QUOTE_CHARS {
            let cut: String = text.chars().take(REPLY_QUOTE_CHARS).collect();
            out.push(format!(
                "> {}… (full text: chat message {seq})",
                cut.trim_end()
            ));
        } else if !text.is_empty() {
            out.push(format!("> {text}"));
        }
    }
    out.join("\n").into()
}

#[cfg(test)]
mod tests {
    use super::condense_reply_quotes;

    #[test]
    fn reply_quotes_keep_the_source_and_a_short_excerpt() {
        let long = "word ".repeat(80);
        let content =
            format!("Please do this\n\n> @claude · #2252\n> {long}\n>\n> second paragraph…");
        let condensed = condense_reply_quotes(&content);
        let quote = condensed.lines().nth(3).unwrap();
        assert!(condensed.starts_with("Please do this\n\n> @claude · #2252\n> word word"));
        assert!(
            quote.ends_with("… (full text: chat message 2252)"),
            "{quote}"
        );
        assert!(quote.chars().count() < 200, "{quote}");
        assert_eq!(condensed.lines().count(), 4);
    }

    #[test]
    fn short_replies_and_other_quotes_are_unchanged() {
        let short = "Thanks\n\n> @codex · #12\n> Done.";
        assert_eq!(condense_reply_quotes(short), short);
        let selection = format!("> {}\n\nWhy?", "selected text ".repeat(40));
        assert!(matches!(
            condense_reply_quotes(&selection),
            std::borrow::Cow::Borrowed(_)
        ));
        let lookalike = "> @not a handle · #12\n> body";
        assert_eq!(condense_reply_quotes(lookalike), lookalike);
    }
}
