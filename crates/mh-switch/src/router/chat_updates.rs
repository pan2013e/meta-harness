use mh_core::{ChatMessage, MessageKind, SenderKind};

const GROUP_CHAT_BODY_BUDGET: usize = 6_000;
const GROUP_CHAT_LATEST_LIMIT: usize = 3_000;
const GROUP_CHAT_MESSAGE_LIMIT: usize = 800;

pub(super) fn format_group_chat_updates(
    title: &str,
    handle: &str,
    messages: &[ChatMessage],
) -> (String, String) {
    if messages.is_empty() {
        return (String::new(), String::new());
    }

    let bodies: Vec<_> = messages.iter().map(message_context_text).collect();
    let latest_handoff = messages.iter().zip(&bodies).rposition(|(message, body)| {
        message.sender_id != handle
            && matches!(message.kind, MessageKind::Text | MessageKind::ConsultThread)
            && message.metadata["cancelled"] != true
            && message.metadata["consult_status"] != "Cancelled"
            && !body.trim().is_empty()
    });
    let mut shown = vec![0; messages.len()];
    let mut remaining = GROUP_CHAT_BODY_BUDGET;
    if let Some(index) = latest_handoff {
        let length = bodies[index].chars().take(GROUP_CHAT_LATEST_LIMIT).count();
        shown[index] = length;
        remaining -= length;
    }
    for (index, body) in bodies.iter().enumerate().rev() {
        if Some(index) != latest_handoff {
            let length = body
                .chars()
                .take(remaining.min(GROUP_CHAT_MESSAGE_LIMIT))
                .count();
            shown[index] = length;
            remaining -= length;
        }
    }

    let mut updates =
        format!("<group_chat_updates session=\"{title}\" your_handle=\"@{handle}\">\n");
    let mut overhead = updates.clone();
    for ((message, body), shown_chars) in messages.iter().zip(bodies).zip(shown) {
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
                let total_chars = shown_chars + body[end..].chars().count();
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
    message.content.as_str().into()
}
