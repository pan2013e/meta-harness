use crate::{
    WebAssets,
    routes::{ApiResult, err_resp},
};
use axum::{Json, extract::Query, http::StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};

const PAGE_BYTES: usize = 16 * 1024;

// Keep nearby lines together. For very long lines, split at a UTF-8 character boundary.
fn boundary(bytes: &[u8], nominal: usize) -> usize {
    if nominal == 0 || nominal >= bytes.len() {
        return nominal.min(bytes.len());
    }
    let start = nominal.saturating_sub(256);
    if let Some(offset) = bytes[start..nominal].iter().rposition(|&b| b == b'\n') {
        return start + offset + 1;
    }
    let mut i = nominal;
    while i > 0 && bytes[i] & 0xc0 == 0x80 {
        i -= 1;
    }
    i
}

#[derive(Deserialize)]
pub struct Page {
    page: usize,
}

pub async fn read(Query(q): Query<Page>) -> ApiResult<Value> {
    let file = WebAssets::get("third-party-licenses.txt").ok_or_else(|| {
        err_resp(
            StatusCode::NOT_FOUND,
            "Third-party notices are unavailable in this build.",
        )
    })?;
    let bytes = file.data.as_ref();
    let pages = bytes.len().div_ceil(PAGE_BYTES).max(1);
    if q.page == 0 || q.page > pages {
        return Err(err_resp(StatusCode::NOT_FOUND, "Unknown license page."));
    }
    let start = boundary(bytes, (q.page - 1) * PAGE_BYTES);
    let end = boundary(bytes, q.page * PAGE_BYTES);
    Ok(Json(
        json!({ "pages":pages, "text":String::from_utf8_lossy(&bytes[start..end]) }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn license_pages_reassemble_long_lines_and_multibyte_notices() {
        let full = format!(
            "{}\n{}\n",
            "x".repeat(PAGE_BYTES - 2),
            "東京".repeat(PAGE_BYTES)
        );
        let bytes = full.as_bytes();
        let pages = bytes.len().div_ceil(PAGE_BYTES);
        let chunks: Vec<_> = (0..pages)
            .map(|i| {
                std::str::from_utf8(
                    &bytes[boundary(bytes, i * PAGE_BYTES)..boundary(bytes, (i + 1) * PAGE_BYTES)],
                )
                .unwrap()
            })
            .collect();
        assert_eq!(chunks.concat(), full);
        assert!(chunks.iter().all(|c| c.len() <= PAGE_BYTES + 256));
    }
}
