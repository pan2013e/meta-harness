use std::collections::{BTreeSet, HashSet};

mod geometry;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use mh_core::{
    WhiteboardAnnotation, WhiteboardAuthorKind, WhiteboardChecklistItem,
    WhiteboardChecklistItemInput, WhiteboardCodeRef, WhiteboardDetail, WhiteboardDocument,
    WhiteboardEdge, WhiteboardEdgeDirection, WhiteboardMutationOp, WhiteboardMutationOutcome,
    WhiteboardNode, WhiteboardNodeKind, WhiteboardPlacementHint, WhiteboardRevisionEntry,
    WhiteboardSummary,
};

use crate::{Store, StoreError, from_json_column, now_millis};

const MAX_NODES: usize = 200;
const MAX_EDGES: usize = 400;
const MAX_OPS_PER_MUTATION: usize = 64;
const MAX_BODY_BYTES: usize = 16 * 1024;
const MAX_TITLE_CHARS: usize = 140;
const MAX_DESC_CHARS: usize = 500;
const MAX_LABEL_CHARS: usize = 120;
const MAX_ANNOTATION_CHARS: usize = 2000;
const MAX_CHECKLIST_ITEMS: usize = 64;
const MAX_REVISIONS_PER_BOARD: i64 = 100;
const GRID_SNAP: f64 = 16.0;
const GROUP_PAD: f64 = 24.0;
const GROUP_HEADER: f64 = 52.0;
const CARD_GAP: f64 = 28.0;

#[derive(Debug, Clone)]
pub struct CreateWhiteboardParams {
    pub project_id: Option<String>,
    pub session_id: Option<String>,
    pub title: String,
    pub description: String,
    pub is_default: bool,
    pub actor_kind: WhiteboardAuthorKind,
    pub actor_id: String,
}

#[derive(Debug, Default, Clone)]
pub struct UpdateWhiteboardMetaParams {
    pub title: Option<String>,
    pub description: Option<String>,
    pub archived_at: Option<Option<i64>>,
    pub actor_id: String,
}

impl Store {
    pub fn ensure_default_whiteboard(
        &self,
        project_id: Option<&str>,
        session_id: Option<&str>,
        actor_kind: WhiteboardAuthorKind,
        actor_id: &str,
    ) -> Result<Option<WhiteboardDetail>, StoreError> {
        validate_owner_scope(project_id, session_id)?;
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let total: i64 = if let Some(pid) = project_id {
            tx.query_row(
                "SELECT COUNT(*) FROM whiteboards WHERE project_id = ?1 AND session_id IS NULL",
                params![pid],
                |row| row.get(0),
            )?
        } else {
            tx.query_row(
                "SELECT COUNT(*) FROM whiteboards WHERE project_id IS NULL AND session_id = ?1",
                params![session_id],
                |row| row.get(0),
            )?
        };
        if total > 0 {
            let existing_id: Option<String> = if let Some(pid) = project_id {
                tx.query_row(
                    "SELECT id FROM whiteboards
                     WHERE project_id = ?1 AND session_id IS NULL AND archived_at IS NULL
                     ORDER BY is_default DESC, updated_at DESC LIMIT 1",
                    params![pid],
                    |row| row.get(0),
                )
                .optional()?
            } else {
                tx.query_row(
                    "SELECT id FROM whiteboards
                     WHERE project_id IS NULL AND session_id = ?1 AND archived_at IS NULL
                     ORDER BY is_default DESC, updated_at DESC LIMIT 1",
                    params![session_id],
                    |row| row.get(0),
                )
                .optional()?
            };
            let existing = existing_id
                .map(|id| read_whiteboard_in_conn(&tx, &id))
                .transpose()?;
            tx.commit()?;
            return Ok(existing);
        }
        let default_title = if project_id.is_some() {
            "Project Sketchboard"
        } else {
            "Session Sketchboard"
        };
        let board = insert_whiteboard_in_tx(
            &tx,
            &CreateWhiteboardParams {
                project_id: project_id.map(str::to_owned),
                session_id: session_id.map(str::to_owned),
                title: default_title.into(),
                description: String::new(),
                is_default: true,
                actor_kind,
                actor_id: actor_id.to_owned(),
            },
        )?;
        tx.commit()?;
        Ok(Some(board))
    }

    pub fn list_whiteboards(
        &self,
        project_id: Option<&str>,
        session_id: Option<&str>,
        include_archived: bool,
    ) -> Result<Vec<WhiteboardSummary>, StoreError> {
        validate_owner_scope(project_id, session_id)?;
        let conn = self.conn()?;
        let arch_filter = if include_archived {
            ""
        } else {
            " AND archived_at IS NULL"
        };
        let mut summaries = Vec::new();
        if let Some(pid) = project_id {
            let sql = format!(
                "SELECT id, project_id, session_id, title, description, is_default, revision,
                        document_json, archived_at, created_by, updated_by, created_at, updated_at
                 FROM whiteboards
                 WHERE project_id = ?1 AND session_id IS NULL{arch_filter}
                 ORDER BY is_default DESC, updated_at DESC"
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![pid], map_whiteboard_detail_row)?;
            for row in rows {
                summaries.push(row?.summary);
            }
        } else {
            let sql = format!(
                "SELECT id, project_id, session_id, title, description, is_default, revision,
                        document_json, archived_at, created_by, updated_by, created_at, updated_at
                 FROM whiteboards
                 WHERE project_id IS NULL AND session_id = ?1{arch_filter}
                 ORDER BY is_default DESC, updated_at DESC"
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![session_id], map_whiteboard_detail_row)?;
            for row in rows {
                summaries.push(row?.summary);
            }
        }
        Ok(summaries)
    }

    pub fn create_whiteboard(
        &self,
        params_in: CreateWhiteboardParams,
    ) -> Result<WhiteboardDetail, StoreError> {
        validate_owner_scope(
            params_in.project_id.as_deref(),
            params_in.session_id.as_deref(),
        )?;
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let board = insert_whiteboard_in_tx(&tx, &params_in)?;
        tx.commit()?;
        Ok(board)
    }

    pub fn get_whiteboard(&self, board_id: &str) -> Result<WhiteboardDetail, StoreError> {
        let conn = self.conn()?;
        read_whiteboard_in_conn(&conn, board_id)
    }

    pub fn update_whiteboard_meta(
        &self,
        board_id: &str,
        patch: UpdateWhiteboardMetaParams,
    ) -> Result<WhiteboardDetail, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut detail = read_whiteboard_in_conn(&tx, board_id)?;
        if let Some(title) = patch.title {
            let trimmed = validate_title(&title)?;
            detail.summary.title = trimmed;
        }
        if let Some(desc) = patch.description {
            detail.summary.description = truncate_chars(desc.trim(), MAX_DESC_CHARS);
        }
        if let Some(archived) = patch.archived_at {
            if archived.is_some() && detail.summary.archived_at.is_none() {
                let another_active: bool = tx.query_row(
                    "SELECT EXISTS (
                        SELECT 1 FROM whiteboards
                        WHERE project_id IS ?1 AND session_id IS ?2 AND id != ?3 AND archived_at IS NULL
                    )",
                    params![detail.summary.project_id, detail.summary.session_id, board_id],
                    |row| row.get(0),
                )?;
                if !another_active {
                    return Err(StoreError::Conflict(
                        "Create or restore another Sketchboard before archiving the last active board.".into(),
                    ));
                }
                tx.execute(
                    "UPDATE sessions SET active_whiteboard_id = NULL WHERE active_whiteboard_id = ?1",
                    params![board_id],
                )?;
            }
            detail.summary.archived_at = archived;
        }
        detail.summary.updated_by = normalize_actor(&patch.actor_id, "user");
        detail.summary.updated_at = now_millis();

        tx.execute(
            "UPDATE whiteboards
             SET title = ?1, description = ?2, archived_at = ?3, updated_by = ?4, updated_at = ?5
             WHERE id = ?6",
            params![
                detail.summary.title,
                detail.summary.description,
                detail.summary.archived_at,
                detail.summary.updated_by,
                detail.summary.updated_at,
                board_id,
            ],
        )?;
        tx.commit()?;
        Ok(detail)
    }

    pub fn delete_whiteboard(&self, board_id: &str) -> Result<WhiteboardSummary, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let detail = read_whiteboard_in_conn(&tx, board_id)?;
        tx.execute(
            "UPDATE sessions SET active_whiteboard_id = NULL WHERE active_whiteboard_id = ?1",
            params![board_id],
        )?;
        tx.execute("DELETE FROM whiteboards WHERE id = ?1", params![board_id])?;
        tx.commit()?;
        Ok(detail.summary)
    }

    pub fn mutate_whiteboard(
        &self,
        board_id: &str,
        expected_revision: Option<i64>,
        actor_kind: WhiteboardAuthorKind,
        actor_id: &str,
        ops: Vec<WhiteboardMutationOp>,
    ) -> Result<WhiteboardMutationOutcome, StoreError> {
        if ops.is_empty() {
            return Err(StoreError::Validation(
                "At least one whiteboard operation is required.".into(),
            ));
        }
        if ops.len() > MAX_OPS_PER_MUTATION {
            return Err(StoreError::Validation(format!(
                "Too many operations in one batch (max {MAX_OPS_PER_MUTATION})."
            )));
        }

        let actor_id = normalize_actor(actor_id, actor_kind.as_str());
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut detail = read_whiteboard_in_conn(&tx, board_id)?;

        if let Some(exp) = expected_revision
            && exp != detail.summary.revision
        {
            return Err(StoreError::Conflict(format!(
                "Whiteboard revision conflict: expected {exp}, current {}. Call whiteboard_read to refresh.",
                detail.summary.revision
            )));
        }

        let now = now_millis();
        let mut doc = detail.document.clone();
        let mut added_node_ids = Vec::new();
        let mut updated_node_ids = Vec::new();
        let mut deleted_node_ids = Vec::new();
        let mut added_edge_ids = Vec::new();
        let mut updated_edge_ids = Vec::new();
        let mut deleted_edge_ids = Vec::new();
        let mut annotated_node_ids = Vec::new();
        let mut changed_node_ids = Vec::new();
        let mut agent_batch = BTreeSet::new();

        let plan_locked = crate::sketchboard_plans::plan_locked_cards(&tx, board_id)?;
        for operation in &ops {
            if matches!(
                operation,
                WhiteboardMutationOp::UpdateNode { id, .. } | WhiteboardMutationOp::DeleteNode { id } | WhiteboardMutationOp::FitNode { id }
                    if plan_locked.contains(id)
            ) || (matches!(operation, WhiteboardMutationOp::AutoArrange { .. })
                && !plan_locked.is_empty())
            {
                return Err(StoreError::Conflict(
                    "This change would edit cards locked by a running plan.".into(),
                ));
            }
        }
        for op in ops {
            match op {
                WhiteboardMutationOp::AddNode {
                    id,
                    kind,
                    title,
                    body,
                    status,
                    color,
                    group_id,
                    checklist,
                    code_ref,
                    x,
                    y,
                    w,
                    h,
                    locked,
                    placement,
                } => {
                    if doc.nodes.len() >= MAX_NODES {
                        return Err(StoreError::Validation(format!(
                            "Whiteboard card limit reached (max {MAX_NODES})."
                        )));
                    }
                    let node_id = match id {
                        Some(raw) => {
                            let clean = validate_custom_id(&raw, "node")?;
                            if doc.nodes.iter().any(|n| n.id == clean) {
                                return Err(StoreError::Conflict(format!(
                                    "Node id `{clean}` already exists."
                                )));
                            }
                            clean
                        }
                        None => format!("wn_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
                    };
                    let title = validate_optional_title(&title, kind)?;
                    let body = validate_body(body.as_deref().unwrap_or_default())?;
                    if actor_kind == WhiteboardAuthorKind::Agent && locked == Some(true) {
                        return Err(StoreError::Validation(
                            "Agents cannot create locked human-only cards.".into(),
                        ));
                    }
                    let effective_locked = match actor_kind {
                        WhiteboardAuthorKind::User => locked.unwrap_or(true),
                        WhiteboardAuthorKind::Agent => false,
                    };
                    let effective_group_id = group_id
                        .or_else(|| placement.as_ref().and_then(|p| p.group_id.clone()))
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                    if let Some(gid) = effective_group_id.as_deref() {
                        validate_group_membership(&doc, &node_id, kind, gid)?;
                    }
                    let checklist = normalize_checklist(checklist.unwrap_or_default())?;
                    let code_ref = normalize_code_ref(code_ref)?;
                    let color = color
                        .map(|c| truncate_chars(c.trim(), 32))
                        .filter(|c| !c.is_empty());

                    let (def_w, def_h) = if actor_kind == WhiteboardAuthorKind::Agent {
                        geometry::estimate_size(kind, &title, &body, checklist.len())
                    } else {
                        kind.default_size()
                    };
                    if actor_kind == WhiteboardAuthorKind::Agent
                        && kind != WhiteboardNodeKind::Group
                        && x.is_none()
                        && y.is_none()
                        && effective_group_id.is_none()
                        && placement
                            .as_ref()
                            .is_none_or(|hint| hint.relative_to.is_none())
                    {
                        agent_batch.insert(node_id.clone());
                    }
                    let width = w.unwrap_or(def_w).clamp(160.0, 1600.0);
                    let height = h.unwrap_or(def_h).clamp(90.0, 1600.0);
                    let (pos_x, pos_y) = resolve_node_placement(
                        &mut doc,
                        kind,
                        x,
                        y,
                        width,
                        height,
                        effective_group_id.as_deref(),
                        placement.as_ref(),
                    );

                    doc.nodes.push(WhiteboardNode {
                        id: node_id.clone(),
                        kind,
                        title,
                        body,
                        status,
                        color,
                        group_id: effective_group_id,
                        checklist,
                        code_ref,
                        annotations: Vec::new(),
                        x: pos_x,
                        y: pos_y,
                        w: width,
                        h: height,
                        author_kind: actor_kind,
                        author_id: actor_id.clone(),
                        locked: effective_locked,
                        size_locked: w.is_some() || h.is_some(),
                        created_at: now,
                        updated_at: now,
                    });
                    added_node_ids.push(node_id.clone());
                    push_unique(&mut changed_node_ids, &node_id);
                }
                WhiteboardMutationOp::UpdateNode {
                    id,
                    title,
                    body,
                    status,
                    color,
                    group_id,
                    checklist,
                    code_ref,
                    x,
                    y,
                    w,
                    h,
                    locked,
                } => {
                    let idx = doc
                        .nodes
                        .iter()
                        .position(|n| n.id == id)
                        .ok_or_else(|| StoreError::NotFound(format!("whiteboard node {id}")))?;
                    if actor_kind == WhiteboardAuthorKind::Agent {
                        if doc.nodes[idx].locked {
                            return Err(StoreError::Validation(format!(
                                "Card '{}' ({}) is human-authored/locked. Use `add_annotation` or `add_edge` instead of modifying it.",
                                doc.nodes[idx].title, doc.nodes[idx].id
                            )));
                        }
                        if locked == Some(true) {
                            return Err(StoreError::Validation("Agents cannot lock cards.".into()));
                        }
                    }
                    let node_kind = doc.nodes[idx].kind;
                    if let Some(Some(gid)) = &group_id {
                        let trimmed = gid.trim();
                        if !trimmed.is_empty() {
                            validate_group_membership(&doc, &id, node_kind, trimmed)?;
                        }
                    }
                    let content_changed = title.is_some() || body.is_some() || checklist.is_some();
                    let node = &mut doc.nodes[idx];
                    let previous_height = node.h;
                    if w.is_some() || h.is_some() {
                        node.size_locked = true;
                    }
                    if let Some(t) = title {
                        node.title = validate_optional_title(&t, node_kind)?;
                    }
                    if let Some(b) = body {
                        node.body = validate_body(&b)?;
                    }
                    if let Some(st) = status {
                        node.status = st;
                    }
                    if let Some(c) = color {
                        node.color = c
                            .map(|v| truncate_chars(v.trim(), 32))
                            .filter(|v| !v.is_empty());
                    }
                    if let Some(gid) = group_id {
                        node.group_id = gid.map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
                    }
                    if let Some(items) = checklist {
                        node.checklist = normalize_checklist(items)?;
                    }
                    if let Some(cref) = code_ref {
                        node.code_ref = normalize_code_ref(cref)?;
                    }
                    if let Some(nx) = x
                        && nx.is_finite()
                    {
                        node.x = nx.clamp(-50_000.0, 50_000.0);
                    }
                    if let Some(ny) = y
                        && ny.is_finite()
                    {
                        node.y = ny.clamp(-50_000.0, 50_000.0);
                    }
                    if let Some(nw) = w
                        && nw.is_finite()
                    {
                        node.w = nw.clamp(160.0, 2400.0);
                    }
                    if let Some(nh) = h
                        && nh.is_finite()
                    {
                        node.h = nh.clamp(90.0, 2400.0);
                    }
                    if let Some(lk) = locked
                        && actor_kind == WhiteboardAuthorKind::User
                    {
                        node.locked = lk;
                    }
                    node.updated_at = now;
                    if content_changed
                        && !node.size_locked
                        && node.kind != WhiteboardNodeKind::Group
                        && node.author_kind == WhiteboardAuthorKind::Agent
                    {
                        geometry::fit(node);
                    }
                    let grew = node.h > previous_height;
                    push_unique(&mut updated_node_ids, &id);
                    push_unique(&mut changed_node_ids, &id);
                    if grew {
                        for moved in geometry::push_down(&mut doc, &id, &plan_locked) {
                            push_unique(&mut updated_node_ids, &moved);
                            push_unique(&mut changed_node_ids, &moved);
                        }
                    }
                }
                WhiteboardMutationOp::FitNode { id } => {
                    let node = doc
                        .nodes
                        .iter_mut()
                        .find(|node| node.id == id)
                        .ok_or_else(|| StoreError::NotFound(format!("whiteboard node {id}")))?;
                    if actor_kind == WhiteboardAuthorKind::Agent && node.locked {
                        return Err(StoreError::Validation(
                            "Agents cannot resize a locked card.".into(),
                        ));
                    }
                    let previous_height = node.h;
                    node.size_locked = false;
                    geometry::fit(node);
                    node.updated_at = now;
                    let grew = node.h > previous_height;
                    push_unique(&mut updated_node_ids, &id);
                    push_unique(&mut changed_node_ids, &id);
                    if grew {
                        for moved in geometry::push_down(&mut doc, &id, &plan_locked) {
                            push_unique(&mut updated_node_ids, &moved);
                            push_unique(&mut changed_node_ids, &moved);
                        }
                    }
                }
                WhiteboardMutationOp::DeleteNode { id } => {
                    agent_batch.remove(&id);
                    let idx = doc
                        .nodes
                        .iter()
                        .position(|n| n.id == id)
                        .ok_or_else(|| StoreError::NotFound(format!("whiteboard node {id}")))?;
                    if actor_kind == WhiteboardAuthorKind::Agent && doc.nodes[idx].locked {
                        return Err(StoreError::Validation(format!(
                            "Card '{}' ({}) is human-authored/locked and cannot be deleted by agents.",
                            doc.nodes[idx].title, doc.nodes[idx].id
                        )));
                    }
                    if doc.nodes[idx].kind == WhiteboardNodeKind::Group
                        && doc.nodes.iter().any(|child| {
                            child.group_id.as_deref() == Some(&id)
                                && (plan_locked.contains(&child.id)
                                    || (child.locked && actor_kind == WhiteboardAuthorKind::Agent))
                        })
                    {
                        return Err(StoreError::Validation(
                            "This group contains a locked card.".into(),
                        ));
                    }
                    let removed = doc.nodes.remove(idx);
                    if removed.kind == WhiteboardNodeKind::Group {
                        for child in &mut doc.nodes {
                            if child.group_id.as_deref() == Some(&id) {
                                child.group_id = None;
                            }
                        }
                    }
                    doc.edges
                        .retain(|e| e.from_node_id != id && e.to_node_id != id);
                    push_unique(&mut deleted_node_ids, &id);
                    push_unique(&mut changed_node_ids, &id);
                }
                WhiteboardMutationOp::AddAnnotation { node_id, text } => {
                    let clean_text = text.trim();
                    if clean_text.is_empty() {
                        return Err(StoreError::Validation(
                            "Annotation text must not be empty.".into(),
                        ));
                    }
                    let node = doc
                        .nodes
                        .iter_mut()
                        .find(|n| n.id == node_id)
                        .ok_or_else(|| {
                            StoreError::NotFound(format!("whiteboard node {node_id}"))
                        })?;
                    if node.annotations.len() >= 50 {
                        node.annotations.remove(0);
                    }
                    node.annotations.push(WhiteboardAnnotation {
                        id: format!("wa_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
                        author_kind: actor_kind,
                        author_id: actor_id.clone(),
                        text: truncate_chars(clean_text, MAX_ANNOTATION_CHARS),
                        created_at: now,
                    });
                    node.updated_at = now;
                    push_unique(&mut annotated_node_ids, &node_id);
                    push_unique(&mut changed_node_ids, &node_id);
                }
                WhiteboardMutationOp::AddEdge {
                    id,
                    from_node_id,
                    to_node_id,
                    label,
                    direction,
                } => {
                    if doc.edges.len() >= MAX_EDGES {
                        return Err(StoreError::Validation(format!(
                            "Whiteboard connection limit reached (max {MAX_EDGES})."
                        )));
                    }
                    if from_node_id == to_node_id {
                        return Err(StoreError::Validation(
                            "A connection cannot point from a card to itself.".into(),
                        ));
                    }
                    if !doc.nodes.iter().any(|n| n.id == from_node_id) {
                        return Err(StoreError::NotFound(format!(
                            "source whiteboard node {from_node_id}"
                        )));
                    }
                    if !doc.nodes.iter().any(|n| n.id == to_node_id) {
                        return Err(StoreError::NotFound(format!(
                            "target whiteboard node {to_node_id}"
                        )));
                    }
                    let edge_id = match id {
                        Some(raw) => {
                            let clean = validate_custom_id(&raw, "edge")?;
                            if doc.edges.iter().any(|e| e.id == clean) {
                                return Err(StoreError::Conflict(format!(
                                    "Edge id `{clean}` already exists."
                                )));
                            }
                            clean
                        }
                        None => format!("we_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
                    };
                    let label = truncate_chars(
                        label.as_deref().unwrap_or_default().trim(),
                        MAX_LABEL_CHARS,
                    );
                    doc.edges.push(WhiteboardEdge {
                        id: edge_id.clone(),
                        from_node_id: from_node_id.clone(),
                        to_node_id: to_node_id.clone(),
                        label,
                        direction: direction.unwrap_or_default(),
                        author_kind: actor_kind,
                        author_id: actor_id.clone(),
                        created_at: now,
                        updated_at: now,
                    });
                    added_edge_ids.push(edge_id);
                    push_unique(&mut changed_node_ids, &from_node_id);
                    push_unique(&mut changed_node_ids, &to_node_id);
                }
                WhiteboardMutationOp::UpdateEdge {
                    id,
                    label,
                    direction,
                } => {
                    let edge = doc
                        .edges
                        .iter_mut()
                        .find(|e| e.id == id)
                        .ok_or_else(|| StoreError::NotFound(format!("whiteboard edge {id}")))?;
                    if actor_kind == WhiteboardAuthorKind::Agent
                        && edge.author_kind == WhiteboardAuthorKind::User
                    {
                        return Err(StoreError::Validation(
                            "Agents cannot modify human-authored connections.".into(),
                        ));
                    }
                    if let Some(l) = label {
                        edge.label = truncate_chars(l.trim(), MAX_LABEL_CHARS);
                    }
                    if let Some(dir) = direction {
                        edge.direction = dir;
                    }
                    edge.updated_at = now;
                    push_unique(&mut updated_edge_ids, &id);
                }
                WhiteboardMutationOp::DeleteEdge { id } => {
                    let idx = doc
                        .edges
                        .iter()
                        .position(|e| e.id == id)
                        .ok_or_else(|| StoreError::NotFound(format!("whiteboard edge {id}")))?;
                    if actor_kind == WhiteboardAuthorKind::Agent
                        && doc.edges[idx].author_kind == WhiteboardAuthorKind::User
                    {
                        return Err(StoreError::Validation(
                            "Agents cannot delete human-authored connections.".into(),
                        ));
                    }
                    doc.edges.remove(idx);
                    push_unique(&mut deleted_edge_ids, &id);
                }
                WhiteboardMutationOp::AutoArrange { group_id } => {
                    auto_arrange_document(
                        &mut doc,
                        group_id.as_deref(),
                        actor_kind == WhiteboardAuthorKind::User,
                    );
                }
            }
        }

        for id in geometry::place_agent_batch(&mut doc, &agent_batch) {
            push_unique(&mut changed_node_ids, &id);
        }
        let summary = describe_revision(&detail.document, &doc);
        let revision_entry = if summary.is_empty() {
            WhiteboardRevisionEntry {
                id: 0,
                board_id: board_id.to_owned(),
                revision: detail.summary.revision,
                actor_kind,
                actor_id,
                summary: "no changes".into(),
                changed_node_ids: Vec::new(),
                created_at: now,
            }
        } else {
            let next_rev = detail.summary.revision + 1;
            let doc_json = serde_json::to_string(&doc)?;
            tx.execute(
                "UPDATE whiteboards
                 SET revision = ?1, document_json = ?2, updated_by = ?3, updated_at = ?4
                 WHERE id = ?5",
                params![next_rev, doc_json, actor_id, now, board_id],
            )?;
            let rev_entry = record_revision_in_tx(
                &tx,
                board_id,
                next_rev,
                actor_kind,
                &actor_id,
                &summary,
                &changed_node_ids,
                &doc_json,
                now,
            )?;
            detail.summary.revision = next_rev;
            detail.summary.node_count = doc.nodes.len();
            detail.summary.group_count = doc
                .nodes
                .iter()
                .filter(|n| n.kind == WhiteboardNodeKind::Group)
                .count();
            detail.summary.edge_count = doc.edges.len();
            detail.summary.updated_by = actor_id;
            detail.summary.updated_at = now;
            detail.document = doc;
            rev_entry
        };

        tx.commit()?;
        Ok(WhiteboardMutationOutcome {
            board: detail,
            revision_entry,
            added_node_ids,
            updated_node_ids,
            deleted_node_ids,
            added_edge_ids,
            updated_edge_ids,
            deleted_edge_ids,
            annotated_node_ids,
        })
    }

    pub fn list_whiteboard_revisions(
        &self,
        board_id: &str,
        limit: u32,
    ) -> Result<Vec<WhiteboardRevisionEntry>, StoreError> {
        let conn = self.conn()?;
        let _ = read_whiteboard_in_conn(&conn, board_id)?;
        let limit_i = i64::from(limit.clamp(1, 100));
        let mut stmt = conn.prepare(
            "SELECT r.id, r.board_id, r.revision, r.actor_kind, r.actor_id, r.summary,
                    r.changed_node_ids_json, r.created_at, r.snapshot_json, previous.snapshot_json
             FROM whiteboard_revisions r
             LEFT JOIN whiteboard_revisions previous ON previous.board_id = r.board_id AND previous.revision = r.revision - 1
             WHERE r.board_id = ?1 AND r.summary != 'no changes'
             ORDER BY r.revision DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![board_id, limit_i], |row| {
            let summary: String = row.get(5)?;
            let summary = if summary.starts_with(['+', '-', '~']) || summary == "updated board" {
                if let Some(previous) = row.get::<_, Option<String>>(9)? {
                    let before = from_json_column(&previous, 9)?;
                    let after = from_json_column(row.get_ref(8)?.as_str()?, 8)?;
                    describe_revision(&before, &after)
                } else {
                    summary
                }
            } else {
                summary
            };
            Ok(WhiteboardRevisionEntry {
                id: row.get(0)?,
                board_id: row.get(1)?,
                revision: row.get(2)?,
                actor_kind: WhiteboardAuthorKind::parse(&row.get::<_, String>(3)?),
                actor_id: row.get(4)?,
                summary,
                changed_node_ids: from_json_column(row.get_ref(6)?.as_str()?, 6)?,
                created_at: row.get(7)?,
            })
        })?;
        let entries = rows.collect::<Result<Vec<_>, _>>()?;
        Ok(entries
            .into_iter()
            .filter(|entry| !entry.summary.is_empty())
            .collect())
    }

    pub fn restore_whiteboard_revision(
        &self,
        board_id: &str,
        target_revision: i64,
        actor_kind: WhiteboardAuthorKind,
        actor_id: &str,
    ) -> Result<WhiteboardMutationOutcome, StoreError> {
        let actor_id = normalize_actor(actor_id, actor_kind.as_str());
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !crate::sketchboard_plans::plan_locked_cards(&tx, board_id)?.is_empty() {
            return Err(StoreError::Conflict(
                "Cancel the running plan before restoring this board.".into(),
            ));
        }

        let mut detail = read_whiteboard_in_conn(&tx, board_id)?;
        let snapshot_json: String = tx
            .query_row(
                "SELECT snapshot_json FROM whiteboard_revisions WHERE board_id = ?1 AND revision = ?2",
                params![board_id, target_revision],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| {
                StoreError::NotFound(format!("whiteboard revision {board_id}@{target_revision}"))
            })?;
        let doc: WhiteboardDocument = serde_json::from_str(&snapshot_json)?;
        let now = now_millis();
        let next_rev = detail.summary.revision + 1;
        let summary = format!("restored revision {target_revision}");
        let changed_node_ids: Vec<String> = doc.nodes.iter().map(|n| n.id.clone()).collect();

        tx.execute(
            "UPDATE whiteboards
             SET revision = ?1, document_json = ?2, updated_by = ?3, updated_at = ?4
             WHERE id = ?5",
            params![next_rev, snapshot_json, actor_id, now, board_id],
        )?;
        let revision_entry = record_revision_in_tx(
            &tx,
            board_id,
            next_rev,
            actor_kind,
            &actor_id,
            &summary,
            &changed_node_ids,
            &snapshot_json,
            now,
        )?;
        detail.summary.revision = next_rev;
        detail.summary.node_count = doc.nodes.len();
        detail.summary.group_count = doc
            .nodes
            .iter()
            .filter(|n| n.kind == WhiteboardNodeKind::Group)
            .count();
        detail.summary.edge_count = doc.edges.len();
        detail.summary.updated_by = actor_id;
        detail.summary.updated_at = now;
        detail.document = doc;
        tx.commit()?;

        Ok(WhiteboardMutationOutcome {
            board: detail,
            revision_entry,
            added_node_ids: Vec::new(),
            updated_node_ids: changed_node_ids,
            deleted_node_ids: Vec::new(),
            added_edge_ids: Vec::new(),
            updated_edge_ids: Vec::new(),
            deleted_edge_ids: Vec::new(),
            annotated_node_ids: Vec::new(),
        })
    }

    pub fn get_member_whiteboard_cursors(
        &self,
        session_id: &str,
        member_handle: &str,
    ) -> Result<std::collections::HashMap<String, i64>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT board_id, last_seen_revision FROM member_whiteboard_cursors
             WHERE session_id = ?1 AND member_handle = ?2",
        )?;
        let rows = stmt.query_map(params![session_id, member_handle], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        rows.collect::<Result<std::collections::HashMap<_, _>, _>>()
            .map_err(Into::into)
    }

    pub fn set_member_whiteboard_cursor(
        &self,
        session_id: &str,
        member_handle: &str,
        board_id: &str,
        revision: i64,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO member_whiteboard_cursors (session_id, member_handle, board_id, last_seen_revision)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(session_id, member_handle, board_id) DO UPDATE SET
                 last_seen_revision = MAX(member_whiteboard_cursors.last_seen_revision, excluded.last_seen_revision)",
            params![session_id, member_handle, board_id, revision],
        )?;
        Ok(())
    }
}

pub fn export_whiteboard_markdown(board: &WhiteboardDetail) -> String {
    let mut out = String::new();
    out.push_str(&format!("# {}\n", board.summary.title));
    if !board.summary.description.trim().is_empty() {
        out.push_str(&format!("\n{}\n", board.summary.description.trim()));
    }
    out.push_str(&format!(
        "\n_Revision {} · {} cards · {} connections_\n",
        board.summary.revision, board.summary.node_count, board.summary.edge_count
    ));

    let groups: Vec<&WhiteboardNode> = board
        .document
        .nodes
        .iter()
        .filter(|n| n.kind == WhiteboardNodeKind::Group)
        .collect();
    let group_ids: HashSet<&str> = groups.iter().map(|g| g.id.as_str()).collect();

    for group in &groups {
        out.push_str(&format!("\n## {}\n", group.title));
        if !group.body.trim().is_empty() {
            out.push_str(&format!("\n{}\n", group.body.trim()));
        }
        let children: Vec<&WhiteboardNode> = board
            .document
            .nodes
            .iter()
            .filter(|n| {
                n.kind != WhiteboardNodeKind::Group && n.group_id.as_deref() == Some(&group.id)
            })
            .collect();
        for child in children {
            append_markdown_node(&mut out, child);
        }
    }

    let ungrouped: Vec<&WhiteboardNode> = board
        .document
        .nodes
        .iter()
        .filter(|n| {
            n.kind != WhiteboardNodeKind::Group
                && n.group_id
                    .as_deref()
                    .is_none_or(|gid| !group_ids.contains(gid))
        })
        .collect();
    if !ungrouped.is_empty() {
        out.push_str("\n## Cards\n");
        for node in ungrouped {
            append_markdown_node(&mut out, node);
        }
    }

    if !board.document.edges.is_empty() {
        out.push_str("\n## Connections\n\n");
        for edge in &board.document.edges {
            let from_title = board
                .document
                .nodes
                .iter()
                .find(|n| n.id == edge.from_node_id)
                .map(|n| n.title.as_str())
                .unwrap_or(&edge.from_node_id);
            let to_title = board
                .document
                .nodes
                .iter()
                .find(|n| n.id == edge.to_node_id)
                .map(|n| n.title.as_str())
                .unwrap_or(&edge.to_node_id);
            let arrow = match edge.direction {
                WhiteboardEdgeDirection::Directed => "-->",
                WhiteboardEdgeDirection::Bidirectional => "<-->",
                WhiteboardEdgeDirection::Undirected => "---",
            };
            if edge.label.trim().is_empty() {
                out.push_str(&format!("- **{from_title}** {arrow} **{to_title}**\n"));
            } else {
                out.push_str(&format!(
                    "- **{from_title}** --({})--> **{to_title}**\n",
                    edge.label.trim()
                ));
            }
        }
    }

    out
}

fn append_markdown_node(out: &mut String, node: &WhiteboardNode) {
    let status_suffix = node
        .status
        .map(|s| format!(" `[{}]`", s.as_str()))
        .unwrap_or_default();
    let author = if node.author_kind == WhiteboardAuthorKind::Agent {
        format!("@{}", node.author_id)
    } else {
        node.author_id.clone()
    };
    out.push_str(&format!(
        "\n### {}{} _({})_\n",
        node.title, status_suffix, author
    ));
    if let Some(cref) = &node.code_ref {
        let lines = match (cref.start_line, cref.end_line) {
            (Some(s), Some(e)) if e > s => format!(":{s}-{e}"),
            (Some(s), _) => format!(":{s}"),
            _ => String::new(),
        };
        out.push_str(&format!("\nRef: `{}{lines}`", cref.path));
        if let Some(sym) = &cref.symbol {
            out.push_str(&format!(" (`{sym}`)"));
        }
        out.push('\n');
    }
    if node.kind == WhiteboardNodeKind::Mermaid {
        out.push_str(&format!("\n```mermaid\n{}\n```\n", node.body.trim()));
    } else if !node.body.trim().is_empty() {
        out.push_str(&format!("\n{}\n", node.body.trim()));
    }
    if !node.checklist.is_empty() {
        out.push('\n');
        for item in &node.checklist {
            let mark = if item.done { "x" } else { " " };
            let assignee = item
                .assignee
                .as_deref()
                .map(|a| format!(" (@{a})"))
                .unwrap_or_default();
            out.push_str(&format!("- [{mark}] {}{assignee}\n", item.text));
        }
    }
    if !node.annotations.is_empty() {
        out.push('\n');
        for ann in &node.annotations {
            let who = if ann.author_kind == WhiteboardAuthorKind::Agent {
                format!("@{}", ann.author_id)
            } else {
                ann.author_id.clone()
            };
            out.push_str(&format!("> **{who}:** {}\n", ann.text));
        }
    }
}

fn validate_owner_scope(
    project_id: Option<&str>,
    session_id: Option<&str>,
) -> Result<(), StoreError> {
    match (project_id, session_id) {
        (Some(_), None) | (None, Some(_)) => Ok(()),
        _ => Err(StoreError::Validation(
            "Whiteboard must belong to either a project or a standalone Quick Session.".into(),
        )),
    }
}

fn validate_title(title: &str) -> Result<String, StoreError> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Err(StoreError::Validation(
            "Whiteboard title must not be empty.".into(),
        ));
    }
    Ok(truncate_chars(trimmed, MAX_TITLE_CHARS))
}

fn validate_optional_title(title: &str, kind: WhiteboardNodeKind) -> Result<String, StoreError> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        Ok(match kind {
            WhiteboardNodeKind::Note => "Untitled note".into(),
            WhiteboardNodeKind::Checklist => "Checklist".into(),
            WhiteboardNodeKind::CodeRef => "Code reference".into(),
            WhiteboardNodeKind::Mermaid => "Diagram".into(),
            WhiteboardNodeKind::Group => "Group".into(),
        })
    } else {
        Ok(truncate_chars(trimmed, MAX_TITLE_CHARS))
    }
}

fn validate_body(body: &str) -> Result<String, StoreError> {
    if body.len() > MAX_BODY_BYTES {
        return Err(StoreError::Validation(format!(
            "Card body exceeds {MAX_BODY_BYTES} bytes."
        )));
    }
    Ok(body.to_owned())
}

fn validate_custom_id(raw: &str, kind_label: &str) -> Result<String, StoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(StoreError::Validation(format!(
            "Invalid whiteboard {kind_label} id `{raw}`."
        )));
    }
    Ok(trimmed.to_owned())
}

fn validate_group_membership(
    doc: &WhiteboardDocument,
    node_id: &str,
    node_kind: WhiteboardNodeKind,
    group_id: &str,
) -> Result<(), StoreError> {
    if node_kind == WhiteboardNodeKind::Group {
        return Err(StoreError::Validation(
            "Groups cannot be nested inside another group.".into(),
        ));
    }
    if node_id == group_id {
        return Err(StoreError::Validation(
            "A card cannot belong to itself.".into(),
        ));
    }
    let Some(group) = doc.nodes.iter().find(|n| n.id == group_id) else {
        return Err(StoreError::NotFound(format!("group {group_id}")));
    };
    if group.kind != WhiteboardNodeKind::Group {
        return Err(StoreError::Validation(format!(
            "Target `{group_id}` is not a group."
        )));
    }
    Ok(())
}

fn normalize_checklist(
    items: Vec<WhiteboardChecklistItemInput>,
) -> Result<Vec<WhiteboardChecklistItem>, StoreError> {
    if items.len() > MAX_CHECKLIST_ITEMS {
        return Err(StoreError::Validation(format!(
            "Checklist exceeds {MAX_CHECKLIST_ITEMS} items."
        )));
    }
    Ok(items
        .into_iter()
        .filter_map(|item| {
            let text = item.text.trim();
            if text.is_empty() {
                return None;
            }
            let id = item.id.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| {
                format!("ci_{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
            });
            let assignee = item
                .assignee
                .map(|a| a.trim().trim_start_matches('@').to_string())
                .filter(|a| !a.is_empty());
            Some(WhiteboardChecklistItem {
                id,
                text: truncate_chars(text, 280),
                done: item.done,
                assignee,
            })
        })
        .collect())
}

fn normalize_code_ref(
    code_ref: Option<WhiteboardCodeRef>,
) -> Result<Option<WhiteboardCodeRef>, StoreError> {
    let Some(mut cref) = code_ref else {
        return Ok(None);
    };
    cref.path = cref.path.trim().to_string();
    if cref.path.is_empty() {
        return Err(StoreError::Validation(
            "Code reference path must not be empty.".into(),
        ));
    }
    cref.symbol = cref
        .symbol
        .map(|s| truncate_chars(s.trim(), 120))
        .filter(|s| !s.is_empty());
    cref.turn_id = cref
        .turn_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    cref.session_id = cref
        .session_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    Ok(Some(cref))
}

fn normalize_actor(actor: &str, fallback: &str) -> String {
    let clean = actor.trim().trim_start_matches('@');
    if clean.is_empty() {
        fallback.to_owned()
    } else {
        truncate_chars(clean, 64)
    }
}

fn snap(v: f64) -> f64 {
    (v / GRID_SNAP).round() * GRID_SNAP
}

#[derive(Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Rect {
    fn from_node(node: &WhiteboardNode) -> Self {
        Self {
            x: node.x,
            y: node.y,
            w: node.w,
            h: node.h,
        }
    }
}

fn rects_overlap(a: Rect, b: Rect, margin: f64) -> bool {
    a.x < b.x + b.w + margin
        && a.x + a.w + margin > b.x
        && a.y < b.y + b.h + margin
        && a.y + a.h + margin > b.y
}

fn overlaps_any(
    nodes: &[WhiteboardNode],
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    ignore_id: Option<&str>,
    margin: f64,
) -> bool {
    let candidate = Rect { x, y, w, h };
    nodes.iter().any(|n| {
        ignore_id != Some(n.id.as_str()) && rects_overlap(candidate, Rect::from_node(n), margin)
    })
}

#[allow(clippy::too_many_arguments)]
fn resolve_node_placement(
    doc: &mut WhiteboardDocument,
    kind: WhiteboardNodeKind,
    explicit_x: Option<f64>,
    explicit_y: Option<f64>,
    w: f64,
    h: f64,
    group_id: Option<&str>,
    placement: Option<&WhiteboardPlacementHint>,
) -> (f64, f64) {
    if let (Some(x), Some(y)) = (explicit_x, explicit_y)
        && x.is_finite()
        && y.is_finite()
    {
        let x = x.clamp(-50_000.0, 50_000.0);
        let y = y.clamp(-50_000.0, 50_000.0);
        // Try the requested spot first, then expand around it. The server
        // checks the current document, including concurrent card additions.
        if !overlaps_any(&doc.nodes, x, y, w, h, group_id, 12.0) {
            return (x, y);
        }
        for radius in 1i32..=24 {
            for dx in -radius..=radius {
                for dy in -radius..=radius {
                    if dx.abs().max(dy.abs()) != radius {
                        continue;
                    }
                    let candidate_x =
                        snap(x + f64::from(dx) * (w + 32.0)).clamp(-50_000.0, 50_000.0);
                    let candidate_y =
                        snap(y + f64::from(dy) * (h + 32.0)).clamp(-50_000.0, 50_000.0);
                    if !overlaps_any(&doc.nodes, candidate_x, candidate_y, w, h, group_id, 12.0) {
                        return (candidate_x, candidate_y);
                    }
                }
            }
        }
    }

    if let Some(gid) = group_id
        && let Some(g_idx) = doc.nodes.iter().position(|n| n.id == gid)
    {
        let gx = doc.nodes[g_idx].x;
        let gy = doc.nodes[g_idx].y;
        let gw = doc.nodes[g_idx].w;
        let cols = (((gw - GROUP_PAD * 2.0 + CARD_GAP) / (w + CARD_GAP)).floor() as usize).max(2);
        let non_groups: Vec<WhiteboardNode> = doc
            .nodes
            .iter()
            .filter(|n| n.kind != WhiteboardNodeKind::Group)
            .cloned()
            .collect();

        for row in 0..50 {
            for col in 0..cols {
                let cx = snap(gx + GROUP_PAD + (col as f64) * (w + CARD_GAP));
                let cy = snap(gy + GROUP_HEADER + (row as f64) * (h + CARD_GAP));
                if !overlaps_any(&non_groups, cx, cy, w, h, None, 12.0) {
                    let needed_w = (cx + w + GROUP_PAD) - gx;
                    let needed_h = (cy + h + GROUP_PAD) - gy;
                    if needed_w > doc.nodes[g_idx].w {
                        doc.nodes[g_idx].w = snap(needed_w);
                    }
                    if needed_h > doc.nodes[g_idx].h {
                        doc.nodes[g_idx].h = snap(needed_h);
                    }
                    return (cx, cy);
                }
            }
        }
    }

    if let Some(rel_id) = placement.and_then(|p| p.relative_to.as_deref())
        && let Some(anchor) = doc.nodes.iter().find(|n| n.id == rel_id).cloned()
    {
        let dir = placement
            .and_then(|p| p.position.as_deref())
            .unwrap_or("right");
        let (base_x, base_y, step_x, step_y) = match dir {
            "below" => (anchor.x, anchor.y + anchor.h + 40.0, w + 32.0, 0.0),
            "left" => (anchor.x - w - 40.0, anchor.y, 0.0, h + 32.0),
            "above" => (anchor.x, anchor.y - h - 40.0, w + 32.0, 0.0),
            _ => (anchor.x + anchor.w + 40.0, anchor.y, 0.0, h + 32.0),
        };
        for attempt in 0..40 {
            let cx = snap(base_x + (attempt as f64) * step_x);
            let cy = snap(base_y + (attempt as f64) * step_y);
            if !overlaps_any(&doc.nodes, cx, cy, w, h, None, 16.0) {
                return (cx, cy);
            }
        }
    }

    let step_x = if kind == WhiteboardNodeKind::Group {
        w + 64.0
    } else {
        w.max(300.0) + 40.0
    };
    let step_y = if kind == WhiteboardNodeKind::Group {
        h + 64.0
    } else {
        h.max(200.0) + 40.0
    };
    let cols = if kind == WhiteboardNodeKind::Group {
        2
    } else {
        3
    };
    for row in 0..100 {
        for col in 0..cols {
            let cx = snap(64.0 + (col as f64) * step_x);
            let cy = snap(64.0 + (row as f64) * step_y);
            if !overlaps_any(&doc.nodes, cx, cy, w, h, None, 16.0) {
                return (cx, cy);
            }
        }
    }
    (64.0, 64.0)
}

fn auto_arrange_document(
    doc: &mut WhiteboardDocument,
    target_group_id: Option<&str>,
    allow_move_locked: bool,
) -> usize {
    let mut moved = 0usize;
    if let Some(gid) = target_group_id {
        moved += arrange_group_children(doc, gid, allow_move_locked);
        return moved;
    }

    let group_ids: Vec<String> = doc
        .nodes
        .iter()
        .filter(|n| n.kind == WhiteboardNodeKind::Group)
        .map(|n| n.id.clone())
        .collect();

    if allow_move_locked {
        // First arrange children inside each group relative to group origin, then arrange top-level items.
        for gid in &group_ids {
            moved += arrange_group_children(doc, gid, true);
        }
        let mut cursor_x = 64.0;
        let mut cursor_y = 64.0;
        let mut row_max_h = 0.0f64;
        let max_row_w = 1520.0;
        let valid_groups: HashSet<&str> = group_ids.iter().map(String::as_str).collect();
        let top_ids: Vec<String> = doc
            .nodes
            .iter()
            .filter(|n| {
                n.kind == WhiteboardNodeKind::Group
                    || n.group_id
                        .as_deref()
                        .is_none_or(|gid| !valid_groups.contains(gid))
            })
            .map(|n| n.id.clone())
            .collect();

        for id in top_ids {
            let Some(idx) = doc.nodes.iter().position(|n| n.id == id) else {
                continue;
            };
            let w = doc.nodes[idx].w;
            let h = doc.nodes[idx].h;
            if cursor_x > 64.0 && cursor_x + w > max_row_w {
                cursor_x = 64.0;
                cursor_y = snap(cursor_y + row_max_h + 48.0);
                row_max_h = 0.0;
            }
            let dx = snap(cursor_x) - doc.nodes[idx].x;
            let dy = snap(cursor_y) - doc.nodes[idx].y;
            if dx.abs() > 0.5 || dy.abs() > 0.5 {
                doc.nodes[idx].x += dx;
                doc.nodes[idx].y += dy;
                moved += 1;
                if doc.nodes[idx].kind == WhiteboardNodeKind::Group {
                    for child in &mut doc.nodes {
                        if child.group_id.as_deref() == Some(&id) {
                            child.x += dx;
                            child.y += dy;
                        }
                    }
                }
            }
            cursor_x = snap(cursor_x + w + 48.0);
            row_max_h = row_max_h.max(h);
        }
    } else {
        for gid in &group_ids {
            moved += arrange_group_children(doc, gid, false);
        }
    }
    moved
}

fn arrange_group_children(
    doc: &mut WhiteboardDocument,
    gid: &str,
    allow_move_locked: bool,
) -> usize {
    let Some(g_idx) = doc
        .nodes
        .iter()
        .position(|n| n.id == gid && n.kind == WhiteboardNodeKind::Group)
    else {
        return 0;
    };
    let gx = doc.nodes[g_idx].x;
    let gy = doc.nodes[g_idx].y;
    let mut moved = 0usize;

    let child_indices: Vec<usize> = doc
        .nodes
        .iter()
        .enumerate()
        .filter_map(|(i, n)| {
            (n.kind != WhiteboardNodeKind::Group && n.group_id.as_deref() == Some(gid)).then_some(i)
        })
        .collect();
    if child_indices.is_empty() {
        return 0;
    }

    let mut fixed: Vec<WhiteboardNode> = doc
        .nodes
        .iter()
        .filter(|n| {
            n.kind != WhiteboardNodeKind::Group
                && if allow_move_locked {
                    n.group_id.as_deref() != Some(gid)
                } else {
                    n.group_id.as_deref() != Some(gid) || n.locked
                }
        })
        .cloned()
        .collect();

    let mut max_right = gx + 360.0;
    let mut max_bottom = gy + 240.0;

    for idx in child_indices {
        let can_move = allow_move_locked || !doc.nodes[idx].locked;
        if can_move {
            let w = doc.nodes[idx].w;
            let h = doc.nodes[idx].h;
            let mut placed = None;
            for row in 0..40 {
                for col in 0..3 {
                    let cx = snap(gx + GROUP_PAD + (col as f64) * (w.max(280.0) + CARD_GAP));
                    let cy = snap(gy + GROUP_HEADER + (row as f64) * (h + CARD_GAP));
                    if !overlaps_any(&fixed, cx, cy, w, h, None, 12.0) {
                        placed = Some((cx, cy));
                        break;
                    }
                }
                if placed.is_some() {
                    break;
                }
            }
            if let Some((cx, cy)) = placed {
                if (doc.nodes[idx].x - cx).abs() > 0.5 || (doc.nodes[idx].y - cy).abs() > 0.5 {
                    doc.nodes[idx].x = cx;
                    doc.nodes[idx].y = cy;
                    moved += 1;
                }
                fixed.push(doc.nodes[idx].clone());
            }
        }
        max_right = max_right.max(doc.nodes[idx].x + doc.nodes[idx].w + GROUP_PAD);
        max_bottom = max_bottom.max(doc.nodes[idx].y + doc.nodes[idx].h + GROUP_PAD);
    }

    if allow_move_locked || !doc.nodes[g_idx].locked {
        let new_w = snap((max_right - gx).max(320.0));
        let new_h = snap((max_bottom - gy).max(200.0));
        if (doc.nodes[g_idx].w - new_w).abs() > 0.5 || (doc.nodes[g_idx].h - new_h).abs() > 0.5 {
            doc.nodes[g_idx].w = new_w;
            doc.nodes[g_idx].h = new_h;
            moved += 1;
        }
    }
    moved
}

fn describe_revision(before: &WhiteboardDocument, after: &WhiteboardDocument) -> String {
    let title = |node: &WhiteboardNode| {
        let name = truncate_chars(node.title.trim(), 56);
        if name.is_empty() {
            node.kind.as_str().to_owned()
        } else {
            name
        }
    };
    let old_nodes: std::collections::HashMap<_, _> = before
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node))
        .collect();
    let new_nodes: std::collections::HashMap<_, _> = after
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node))
        .collect();
    let mut actions = Vec::new();
    for node in &after.nodes {
        let Some(old) = old_nodes.get(node.id.as_str()) else {
            actions.push(format!("Added “{}”", title(node)));
            continue;
        };
        if old.title != node.title {
            actions.push(format!("Renamed “{}” to “{}”", title(old), title(node)));
        }
        let fields = [
            (
                old.body != node.body,
                if node.kind == WhiteboardNodeKind::Mermaid {
                    "diagram"
                } else {
                    "content"
                },
            ),
            (old.checklist != node.checklist, "checklist"),
            (old.code_ref != node.code_ref, "code reference"),
            (old.status != node.status, "status"),
            (old.color != node.color, "color"),
            (old.annotations != node.annotations, "annotations"),
        ]
        .into_iter()
        .filter_map(|(changed, field)| changed.then_some(field))
        .collect::<Vec<_>>();
        if !fields.is_empty() {
            actions.push(format!("Edited {} on “{}”", fields.join(", "), title(node)));
        }
        if old.group_id != node.group_id || (old.x, old.y) != (node.x, node.y) {
            actions.push(format!("Moved “{}”", title(node)));
        }
        if (old.w, old.h) != (node.w, node.h) {
            actions.push(format!("Resized “{}”", title(node)));
        }
        if old.size_locked != node.size_locked {
            actions.push(format!(
                "{} size for “{}”",
                if node.size_locked { "Locked" } else { "Fitted" },
                title(node)
            ));
        }
        if old.locked != node.locked {
            actions.push(format!(
                "{} “{}”",
                if node.locked { "Locked" } else { "Unlocked" },
                title(node)
            ));
        }
    }
    for node in &before.nodes {
        if !new_nodes.contains_key(node.id.as_str()) {
            actions.push(format!("Removed “{}”", title(node)));
        }
    }
    let old_edges: std::collections::HashMap<_, _> = before
        .edges
        .iter()
        .map(|edge| (edge.id.as_str(), edge))
        .collect();
    let new_edges: std::collections::HashSet<_> =
        after.edges.iter().map(|edge| edge.id.as_str()).collect();
    let edge_name = |edge: &WhiteboardEdge| {
        let node_title = |id: &str| {
            new_nodes
                .get(id)
                .or_else(|| old_nodes.get(id))
                .map_or_else(|| id.to_owned(), |node| title(node))
        };
        let connection = format!(
            "“{}” to “{}”",
            node_title(&edge.from_node_id),
            node_title(&edge.to_node_id)
        );
        if edge.label.trim().is_empty() {
            connection
        } else {
            format!("{} ({})", connection, truncate_chars(edge.label.trim(), 40))
        }
    };
    for edge in &after.edges {
        match old_edges.get(edge.id.as_str()) {
            None => actions.push(format!("Connected {}", edge_name(edge))),
            Some(old)
                if old.label != edge.label
                    || old.direction != edge.direction
                    || old.from_node_id != edge.from_node_id
                    || old.to_node_id != edge.to_node_id =>
            {
                actions.push(format!("Edited connection {}", edge_name(edge)))
            }
            _ => {}
        }
    }
    for edge in &before.edges {
        if !new_edges.contains(edge.id.as_str()) {
            actions.push(format!("Removed connection {}", edge_name(edge)));
        }
    }
    if actions.len() > 8 {
        let remaining = actions.len() - 8;
        actions.truncate(8);
        actions.push(format!("and {remaining} more edits"));
    }
    actions.join(" · ")
}

fn push_unique(vec: &mut Vec<String>, id: &str) {
    if !vec.iter().any(|existing| existing == id) {
        vec.push(id.to_owned());
    }
}

fn insert_whiteboard_in_tx(
    tx: &Connection,
    params_in: &CreateWhiteboardParams,
) -> Result<WhiteboardDetail, StoreError> {
    let title = validate_title(&params_in.title)?;
    let description = truncate_chars(params_in.description.trim(), MAX_DESC_CHARS);
    let actor_id = normalize_actor(&params_in.actor_id, params_in.actor_kind.as_str());
    let now = now_millis();
    let id = format!("wb_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let doc = WhiteboardDocument::default();
    let doc_json = serde_json::to_string(&doc)?;

    tx.execute(
        "INSERT INTO whiteboards (
            id, project_id, session_id, title, description, is_default,
            revision, document_json, archived_at, created_by, updated_by, created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7, NULL, ?8, ?8, ?9, ?9)",
        params![
            id,
            params_in.project_id,
            params_in.session_id,
            title,
            description,
            i32::from(params_in.is_default),
            doc_json,
            actor_id,
            now,
        ],
    )?;
    record_revision_in_tx(
        tx,
        &id,
        1,
        params_in.actor_kind,
        &actor_id,
        "created board",
        &[],
        &doc_json,
        now,
    )?;

    Ok(WhiteboardDetail {
        summary: WhiteboardSummary {
            id,
            project_id: params_in.project_id.clone(),
            session_id: params_in.session_id.clone(),
            title,
            description,
            is_default: params_in.is_default,
            revision: 1,
            node_count: 0,
            group_count: 0,
            edge_count: 0,
            archived_at: None,
            created_by: actor_id.clone(),
            updated_by: actor_id,
            created_at: now,
            updated_at: now,
        },
        document: doc,
    })
}

#[allow(clippy::too_many_arguments)]
fn record_revision_in_tx(
    tx: &Connection,
    board_id: &str,
    revision: i64,
    actor_kind: WhiteboardAuthorKind,
    actor_id: &str,
    summary: &str,
    changed_node_ids: &[String],
    snapshot_json: &str,
    created_at: i64,
) -> Result<WhiteboardRevisionEntry, StoreError> {
    let changed_json = serde_json::to_string(changed_node_ids)?;
    tx.execute(
        "INSERT INTO whiteboard_revisions (
            board_id, revision, actor_kind, actor_id, summary, changed_node_ids_json, snapshot_json, created_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            board_id,
            revision,
            actor_kind.as_str(),
            actor_id,
            summary,
            changed_json,
            snapshot_json,
            created_at,
        ],
    )?;
    let rev_id = tx.last_insert_rowid();
    tx.execute(
        "DELETE FROM whiteboard_revisions
         WHERE board_id = ?1
           AND revision NOT IN (
               SELECT revision FROM whiteboard_revisions
               WHERE board_id = ?1
               ORDER BY revision DESC
               LIMIT ?2
           )",
        params![board_id, MAX_REVISIONS_PER_BOARD],
    )?;
    Ok(WhiteboardRevisionEntry {
        id: rev_id,
        board_id: board_id.to_owned(),
        revision,
        actor_kind,
        actor_id: actor_id.to_owned(),
        summary: summary.to_owned(),
        changed_node_ids: changed_node_ids.to_vec(),
        created_at,
    })
}

fn read_whiteboard_in_conn(
    conn: &Connection,
    board_id: &str,
) -> Result<WhiteboardDetail, StoreError> {
    conn.query_row(
        "SELECT id, project_id, session_id, title, description, is_default, revision,
                document_json, archived_at, created_by, updated_by, created_at, updated_at
         FROM whiteboards WHERE id = ?1",
        params![board_id],
        map_whiteboard_detail_row,
    )
    .optional()?
    .ok_or_else(|| StoreError::NotFound(format!("whiteboard {board_id}")))
}

fn map_whiteboard_detail_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<WhiteboardDetail> {
    let doc: WhiteboardDocument = from_json_column(row.get_ref(7)?.as_str()?, 7)?;
    let node_count = doc.nodes.len();
    let group_count = doc
        .nodes
        .iter()
        .filter(|n| n.kind == WhiteboardNodeKind::Group)
        .count();
    let edge_count = doc.edges.len();
    Ok(WhiteboardDetail {
        summary: WhiteboardSummary {
            id: row.get(0)?,
            project_id: row.get(1)?,
            session_id: row.get(2)?,
            title: row.get(3)?,
            description: row.get(4)?,
            is_default: row.get::<_, i32>(5)? != 0,
            revision: row.get(6)?,
            node_count,
            group_count,
            edge_count,
            archived_at: row.get(8)?,
            created_by: row.get(9)?,
            updated_by: row.get(10)?,
            created_at: row.get(11)?,
            updated_at: row.get(12)?,
        },
        document: doc,
    })
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    value.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CreateSessionParams;
    use mh_core::{IsolationMode, PermissionPolicy, WhiteboardCardStatus};

    #[test]
    fn archiving_requires_another_active_board_in_the_same_scope() {
        let store = Store::open_in_memory().unwrap();
        let project = store.upsert_project("demo", "/tmp/wb-demo", true).unwrap();
        let board = store
            .ensure_default_whiteboard(Some(&project.id), None, WhiteboardAuthorKind::User, "user")
            .unwrap()
            .unwrap()
            .summary;
        assert_eq!(board.title, "Project Sketchboard");
        let archive = UpdateWhiteboardMetaParams {
            archived_at: Some(Some(10)),
            ..Default::default()
        };

        assert!(matches!(
            store.update_whiteboard_meta(&board.id, archive.clone()),
            Err(StoreError::Conflict(_))
        ));
        let other = store
            .create_whiteboard(CreateWhiteboardParams {
                project_id: Some(project.id),
                session_id: None,
                title: "Alternative".into(),
                description: String::new(),
                is_default: false,
                actor_kind: WhiteboardAuthorKind::User,
                actor_id: "user".into(),
            })
            .unwrap()
            .summary;
        store
            .update_whiteboard_meta(&board.id, archive.clone())
            .unwrap();
        assert!(matches!(
            store.update_whiteboard_meta(&other.id, archive),
            Err(StoreError::Conflict(_))
        ));
    }

    #[test]
    fn whiteboard_crud_semantic_layout_lock_protection_history_and_export() {
        let store = Store::open_in_memory().unwrap();
        let proj = store.upsert_project("demo", "/tmp/wb-demo", true).unwrap();

        let default_board = store
            .ensure_default_whiteboard(Some(&proj.id), None, WhiteboardAuthorKind::User, "user")
            .unwrap()
            .unwrap();
        assert!(default_board.summary.is_default);
        assert_eq!(default_board.summary.revision, 1);

        // User adds a Group and a locked Note inside it
        let user_out = store
            .mutate_whiteboard(
                &default_board.summary.id,
                Some(1),
                WhiteboardAuthorKind::User,
                "user",
                vec![
                    WhiteboardMutationOp::AddNode {
                        id: Some("grp_auth".into()),
                        kind: WhiteboardNodeKind::Group,
                        title: "Auth Architecture".into(),
                        body: None,
                        status: None,
                        color: Some("brand".into()),
                        group_id: None,
                        checklist: None,
                        code_ref: None,
                        x: Some(80.0),
                        y: Some(80.0),
                        w: Some(640.0),
                        h: Some(420.0),
                        locked: None,
                        placement: None,
                    },
                    WhiteboardMutationOp::AddNode {
                        id: Some("note_goal".into()),
                        kind: WhiteboardNodeKind::Note,
                        title: "JWT Contract".into(),
                        body: Some("Use short-lived access tokens".into()),
                        status: Some(WhiteboardCardStatus::Agreed),
                        color: None,
                        group_id: Some("grp_auth".into()),
                        checklist: None,
                        code_ref: None,
                        x: None,
                        y: None,
                        w: None,
                        h: None,
                        locked: None,
                        placement: None,
                    },
                ],
            )
            .unwrap();
        assert_eq!(user_out.board.summary.revision, 2);
        let note_goal = user_out
            .board
            .document
            .nodes
            .iter()
            .find(|n| n.id == "note_goal")
            .unwrap();
        assert!(note_goal.locked);
        assert!(note_goal.x >= 80.0 && note_goal.y >= 120.0);

        // Stale revision fails with Conflict
        let stale = store.mutate_whiteboard(
            &default_board.summary.id,
            Some(1),
            WhiteboardAuthorKind::Agent,
            "codex",
            vec![WhiteboardMutationOp::AutoArrange { group_id: None }],
        );
        assert!(matches!(stale, Err(StoreError::Conflict(_))));

        // Agent cannot edit or delete human-locked card
        let blocked_edit = store.mutate_whiteboard(
            &default_board.summary.id,
            Some(2),
            WhiteboardAuthorKind::Agent,
            "codex",
            vec![WhiteboardMutationOp::UpdateNode {
                id: "note_goal".into(),
                title: Some("Overwritten".into()),
                body: None,
                status: None,
                color: None,
                group_id: None,
                checklist: None,
                code_ref: None,
                x: None,
                y: None,
                w: None,
                h: None,
                locked: None,
            }],
        );
        assert!(matches!(blocked_edit, Err(StoreError::Validation(_))));

        // Agent CAN annotate the locked human card, add a Checklist, CodeRef, Mermaid, and Edge without overlapping
        let agent_out = store
            .mutate_whiteboard(
                &default_board.summary.id,
                Some(2),
                WhiteboardAuthorKind::Agent,
                "codex",
                vec![
                    WhiteboardMutationOp::AddAnnotation {
                        node_id: "note_goal".into(),
                        text: "Confirmed RS256 rotation path.".into(),
                    },
                    WhiteboardMutationOp::AddNode {
                        id: Some("chk_impl".into()),
                        kind: WhiteboardNodeKind::Checklist,
                        title: "Implementation Tasks".into(),
                        body: None,
                        status: Some(WhiteboardCardStatus::Draft),
                        color: None,
                        group_id: Some("grp_auth".into()),
                        checklist: Some(vec![WhiteboardChecklistItemInput {
                            id: None,
                            text: "Verify RS256 keys".into(),
                            done: false,
                            assignee: Some("@codex".into()),
                        }]),
                        code_ref: None,
                        x: None,
                        y: None,
                        w: None,
                        h: None,
                        locked: None,
                        placement: None,
                    },
                    WhiteboardMutationOp::AddNode {
                        id: Some("ref_jwt".into()),
                        kind: WhiteboardNodeKind::CodeRef,
                        title: "Verifier".into(),
                        body: Some("Entrypoint".into()),
                        status: None,
                        color: None,
                        group_id: None,
                        checklist: None,
                        code_ref: Some(WhiteboardCodeRef {
                            path: "src/auth/jwt.rs".into(),
                            start_line: Some(10),
                            end_line: Some(45),
                            symbol: Some("verify_token".into()),
                            turn_id: None,
                            session_id: None,
                        }),
                        x: None,
                        y: None,
                        w: None,
                        h: None,
                        locked: None,
                        placement: Some(WhiteboardPlacementHint {
                            group_id: None,
                            relative_to: Some("grp_auth".into()),
                            position: Some("right".into()),
                        }),
                    },
                    WhiteboardMutationOp::AddEdge {
                        id: None,
                        from_node_id: "note_goal".into(),
                        to_node_id: "ref_jwt".into(),
                        label: Some("implemented in".into()),
                        direction: Some(WhiteboardEdgeDirection::Directed),
                    },
                ],
            )
            .unwrap();
        assert_eq!(agent_out.board.summary.revision, 3);
        let chk = agent_out
            .board
            .document
            .nodes
            .iter()
            .find(|n| n.id == "chk_impl")
            .unwrap();
        assert!(!chk.locked);
        assert_eq!(chk.checklist[0].assignee.as_deref(), Some("codex"));
        let note_after = agent_out
            .board
            .document
            .nodes
            .iter()
            .find(|n| n.id == "note_goal")
            .unwrap();
        assert_eq!(note_after.annotations.len(), 1);
        assert!(!rects_overlap(
            Rect::from_node(note_after),
            Rect::from_node(chk),
            0.0
        ));
        let ref_node = agent_out
            .board
            .document
            .nodes
            .iter()
            .find(|n| n.id == "ref_jwt")
            .unwrap();
        let grp_node = agent_out
            .board
            .document
            .nodes
            .iter()
            .find(|n| n.id == "grp_auth")
            .unwrap();
        assert!(ref_node.x >= grp_node.x + grp_node.w);

        // Export Markdown
        let md = export_whiteboard_markdown(&agent_out.board);
        assert!(md.contains("## Auth Architecture"));
        assert!(md.contains("- [ ] Verify RS256 keys (@codex)"));
        assert!(md.contains("`src/auth/jwt.rs:10-45` (`verify_token`)"));
        assert!(md.contains("Confirmed RS256 rotation path."));

        // Revision history & restore
        let revs = store
            .list_whiteboard_revisions(&default_board.summary.id, 10)
            .unwrap();
        assert_eq!(revs.len(), 3);
        assert_eq!(revs[0].revision, 3);
        let restored = store
            .restore_whiteboard_revision(
                &default_board.summary.id,
                2,
                WhiteboardAuthorKind::User,
                "user",
            )
            .unwrap();
        assert_eq!(restored.board.summary.revision, 4);
        assert_eq!(restored.board.document.nodes.len(), 2);
        assert!(restored.board.document.edges.is_empty());

        // Quick Session board scoping & cursors
        let quick = store
            .create_session(CreateSessionParams {
                id: None,
                project_id: None,
                title: "Quick Sketch".into(),
                base_branch: None,
                base_commit_sha: None,
                integration_branch: None,
                integration_wt_path: None,
                isolation_mode: IsolationMode::SharedCwd,
                orchestrator_member: None,
                confirm_before_dispatch: false,
                max_hops: 6,
                permission_policy: PermissionPolicy::RequireApproval,
            })
            .unwrap();
        let q_board = store
            .ensure_default_whiteboard(None, Some(&quick.id), WhiteboardAuthorKind::User, "user")
            .unwrap()
            .unwrap();
        assert_eq!(q_board.summary.title, "Session Sketchboard");
        assert_eq!(
            q_board.summary.session_id.as_deref(),
            Some(quick.id.as_str())
        );
        store
            .set_member_whiteboard_cursor(&quick.id, "codex", &q_board.summary.id, 3)
            .unwrap();
        let cursors = store
            .get_member_whiteboard_cursors(&quick.id, "codex")
            .unwrap();
        assert_eq!(cursors.get(&q_board.summary.id).copied(), Some(3));

        // Deleting board clears active_whiteboard_id
        store
            .patch_session(
                &quick.id,
                crate::PatchSessionParams {
                    active_whiteboard_id: Some(Some(q_board.summary.id.clone())),
                    ..Default::default()
                },
            )
            .unwrap();
        store.delete_whiteboard(&q_board.summary.id).unwrap();
        assert_eq!(
            store.get_session(&quick.id).unwrap().active_whiteboard_id,
            None
        );
    }
}
