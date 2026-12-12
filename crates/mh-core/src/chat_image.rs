use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;

pub const MAX_CHAT_IMAGES: usize = 12;
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
const MAX_ENCODED_IMAGE_BYTES: usize = MAX_IMAGE_BYTES.div_ceil(3) * 4;
pub const MAX_CHAT_ATTACHMENTS: usize = 12;
// Harnesses read non-image files in chunks, so these can exceed the image cap,
// which follows provider image limits.
pub const MAX_ATTACHMENT_BYTES: usize = 20 * 1024 * 1024;
pub const MAX_TOTAL_ATTACHMENT_BYTES: usize = 40 * 1024 * 1024;
pub const MAX_CHAT_REQUEST_BYTES: usize = MAX_CHAT_IMAGES * MAX_ENCODED_IMAGE_BYTES
    + MAX_TOTAL_ATTACHMENT_BYTES.div_ceil(3) * 4
    + 13 * 1024 * 1024;

#[derive(Deserialize)]
pub struct ChatAttachmentInput {
    filename: String,
    mime_type: String,
    data: String,
}

#[derive(Debug, Clone)]
pub struct ChatAttachment {
    pub id: String,
    pub filename: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
    pub text_excerpt: Option<String>,
}

impl ChatAttachment {
    pub fn decode(input: ChatAttachmentInput) -> Result<Self, &'static str> {
        let filename = input.filename;
        if filename.trim().is_empty()
            || filename.len() > 255
            || filename.contains(['/', '\\'])
            || filename.chars().any(char::is_control)
            || matches!(filename.as_str(), "." | "..")
        {
            return Err("Choose a file with a valid attachment name.");
        }
        if input.data.len() > MAX_ATTACHMENT_BYTES.div_ceil(3) * 4 {
            return Err("Each file must be at most 20 MiB.");
        }
        let bytes = STANDARD
            .decode(input.data)
            .map_err(|_| "Invalid attachment encoding.")?;
        if bytes.len() > MAX_ATTACHMENT_BYTES {
            return Err("Each file must be at most 20 MiB.");
        }
        let mime_type = input.mime_type;
        let mime_type = if mime_type.len() > 127
            || !mime_type.contains('/')
            || !mime_type
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"/+.-_".contains(&byte))
        {
            "application/octet-stream".to_owned()
        } else {
            mime_type
        };
        let text_excerpt = (!bytes.contains(&0))
            .then(|| std::str::from_utf8(&bytes).ok())
            .flatten()
            .map(|text| text[..text.floor_char_boundary(text.len().min(8 * 1024))].to_owned());
        Ok(Self {
            id: format!("att_{}", uuid::Uuid::new_v4().simple()),
            filename,
            mime_type,
            bytes,
            text_excerpt,
        })
    }

    pub fn encode_page(bytes: &[u8]) -> String {
        STANDARD.encode(bytes)
    }
}

#[derive(Deserialize)]
pub struct ChatImageInput {
    mime_type: String,
    data: String,
}

pub struct ChatImage {
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

impl ChatImage {
    pub fn decode(input: ChatImageInput) -> Result<Self, &'static str> {
        if input.data.len() > MAX_ENCODED_IMAGE_BYTES {
            return Err("Each image must be at most 5 MiB.");
        }
        let bytes = STANDARD
            .decode(input.data)
            .map_err(|_| "Invalid image encoding.")?;
        Self::from_bytes(input.mime_type, bytes)
    }

    pub fn from_bytes(mime_type: String, bytes: Vec<u8>) -> Result<Self, &'static str> {
        if bytes.len() > MAX_IMAGE_BYTES {
            return Err("Each image must be at most 5 MiB.");
        }
        let valid = match mime_type.as_str() {
            "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
            "image/jpeg" => bytes.starts_with(b"\xff\xd8\xff"),
            "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
            "image/webp" => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
            _ => return Err("Paste a PNG, JPEG, GIF, or WebP image."),
        };
        if !valid {
            return Err("The image data does not match its declared type.");
        }
        Ok(Self { mime_type, bytes })
    }

    pub fn encode(&self) -> String {
        STANDARD.encode(&self.bytes)
    }
}
