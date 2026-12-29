use serde_json::{Value, json};

use super::{WorkspaceBroker, read_authorized_text};
use crate::AcpError;

const PAGE_BYTES: usize = 32 * 1024;
const MAX_LINES: u32 = 200;

fn unavailable() -> AcpError {
    AcpError::PermissionDenied("Expected a readable UTF-8 file inside the current checkout.".into())
}

fn allowed_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 4096
        && crate::worktree::files::valid_path(path)
        && path.split('/').all(|part| {
            !part.ends_with(['.', ' '])
                && !part.eq_ignore_ascii_case(".vfs-upper")
                && !part.to_ascii_lowercase().starts_with(".mh-discard-")
                && !(cfg!(windows)
                    && part
                        .as_bytes()
                        .windows(2)
                        .any(|pair| pair[0] == b'~' && pair[1].is_ascii_digit()))
        })
}

impl WorkspaceBroker {
    pub(crate) async fn read_workspace_text(
        &self,
        turn_id: &str,
        path: &str,
        line: u32,
        limit: u32,
    ) -> Result<Value, AcpError> {
        if self.active_read_only_turn().await.as_deref() != Some(turn_id) {
            return Err(AcpError::Cancelled);
        }
        if line == 0 || !(1..=MAX_LINES).contains(&limit) {
            return Err(AcpError::PermissionDenied(
                "Use a positive starting line and a limit of 1 to 200 lines.".into(),
            ));
        }
        if !allowed_path(path) {
            return Err(unavailable());
        }
        // Never canonicalize a link into a different authorized target. The
        // scoped open walks the original name without following any links.
        let root = &self.ctx.member_worktree;
        let target = root.join(path);
        self.check_scoped_read(&target)
            .await
            .map_err(|_| unavailable())?;
        // The shared ACP reader caps both the file and the scan at 8 MiB.
        let text = read_authorized_text(root, target, None, None)
            .await
            .map_err(|_| unavailable())?;
        let page = tokio::task::spawn_blocking(move || {
            if text.contains('\0') {
                return Err(unavailable());
            }
            page(&text, line, limit)
        })
        .await
        .map_err(|_| unavailable())??;
        if self.active_read_only_turn().await.as_deref() != Some(turn_id) {
            return Err(AcpError::Cancelled);
        }
        Ok(page)
    }
}

fn page(text: &str, line: u32, limit: u32) -> Result<Value, AcpError> {
    let mut lines = text.lines().skip((line - 1) as usize).peekable();
    let mut content = String::new();
    let mut count = 0;
    while count < limit
        && let Some(next) = lines.peek()
    {
        if content.len() + usize::from(count > 0) + next.len() > PAGE_BYTES {
            if count == 0 {
                return Err(AcpError::PermissionDenied(
                    "This line exceeds the 32 KiB page limit.".into(),
                ));
            }
            break;
        }
        if count > 0 {
            content.push('\n');
        }
        content.push_str(next);
        lines.next();
        count += 1;
    }
    let next_line = lines.peek().map(|_| line + count);
    Ok(json!({"line":line,"line_count":count,"content":content,"next_line":next_line}))
}
