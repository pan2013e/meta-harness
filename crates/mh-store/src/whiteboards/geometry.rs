use std::collections::{BTreeMap, BTreeSet};

use mh_core::{WhiteboardAuthorKind, WhiteboardDocument, WhiteboardNode, WhiteboardNodeKind};

use super::{overlaps_any, snap};

pub(super) fn estimate_size(
    kind: WhiteboardNodeKind,
    title: &str,
    body: &str,
    checklist: usize,
) -> (f64, f64) {
    if kind == WhiteboardNodeKind::Group {
        return kind.default_size();
    }
    let longest = title
        .lines()
        .chain(body.lines())
        .map(line_width)
        .max()
        .unwrap_or(0);
    let width: f64 = if kind == WhiteboardNodeKind::Mermaid || longest > 54 {
        432.0
    } else if longest > 38 || kind == WhiteboardNodeKind::CodeRef {
        352.0
    } else {
        288.0
    };
    let chars = ((width - 32.0) / 7.2).floor() as usize;
    let title_lines = wrapped_lines(title, chars).max(1) as f64;
    let body_height = if kind == WhiteboardNodeKind::Mermaid {
        110.0 + body.lines().filter(|line| !line.trim().is_empty()).count() as f64 * 22.0
    } else {
        wrapped_lines(body, chars) as f64 * 18.0
    };
    let checklist_height = if checklist == 0 {
        0.0
    } else {
        24.0 + checklist as f64 * 28.0
    };
    (
        width,
        (68.0 + title_lines * 20.0 + body_height + checklist_height).clamp(160.0, 640.0),
    )
}

fn line_width(line: &str) -> usize {
    line.chars()
        .map(|ch| match ch {
            '\t' => 4,
            '\u{1100}'..='\u{11ff}'
            | '\u{2e80}'..='\u{a4cf}'
            | '\u{ac00}'..='\u{d7af}'
            | '\u{f900}'..='\u{faff}'
            | '\u{ff00}'..='\u{ffef}' => 2,
            _ => 1,
        })
        .sum()
}

fn wrapped_lines(text: &str, capacity: usize) -> usize {
    text.lines()
        .map(|line| line_width(line).div_ceil(capacity).max(1))
        .sum()
}

pub(super) fn fit(node: &mut WhiteboardNode) {
    (node.w, node.h) = estimate_size(node.kind, &node.title, &node.body, node.checklist.len());
}

pub(super) fn place_agent_batch(
    doc: &mut WhiteboardDocument,
    ids: &BTreeSet<String>,
) -> Vec<String> {
    if ids.is_empty() {
        return Vec::new();
    }
    let mut ranks = ids
        .iter()
        .map(|id| (id.as_str(), 0usize))
        .collect::<BTreeMap<_, _>>();
    for _ in 1..ids.len() {
        let mut changed = false;
        for edge in &doc.edges {
            if edge.direction != mh_core::WhiteboardEdgeDirection::Directed {
                continue;
            }
            if let Some(source) = ranks.get(edge.from_node_id.as_str()).copied()
                && let Some(target) = ranks.get_mut(edge.to_node_id.as_str())
                && *target <= source
                && source < ids.len() - 1
            {
                *target = source + 1;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let mut occupied = doc
        .nodes
        .iter()
        .filter(|node| !ids.contains(&node.id))
        .cloned()
        .collect::<Vec<_>>();
    let bottom = occupied
        .iter()
        .map(|node| node.y + node.h)
        .fold(32.0, f64::max);
    let [anchor_x, anchor_y] = doc.agent_layout_anchor.unwrap_or([64.0, bottom + 40.0]);
    let origin_y = anchor_y.max(bottom + 32.0);
    let mut columns = BTreeMap::<usize, f64>::new();
    let ranked = doc
        .edges
        .iter()
        .any(|edge| ids.contains(&edge.from_node_id) && ids.contains(&edge.to_node_id));
    for node in doc.nodes.iter_mut().filter(|node| ids.contains(&node.id)) {
        let rank = if ranked {
            ranks[node.id.as_str()].min(24)
        } else {
            (0..3)
                .min_by(|a, b| {
                    columns
                        .get(a)
                        .copied()
                        .unwrap_or(origin_y)
                        .total_cmp(&columns.get(b).copied().unwrap_or(origin_y))
                })
                .unwrap_or(0)
        };
        let linked = doc.edges.iter().find_map(|edge| {
            let other = if edge.to_node_id == node.id {
                &edge.from_node_id
            } else if edge.from_node_id == node.id {
                &edge.to_node_id
            } else {
                return None;
            };
            (!ids.contains(other))
                .then(|| occupied.iter().find(|node| &node.id == other))
                .flatten()
        });
        let (x, mut y) = linked.map_or_else(
            || {
                (
                    anchor_x + rank as f64 * 480.0,
                    columns.get(&rank).copied().unwrap_or(origin_y),
                )
            },
            |anchor| (anchor.x + anchor.w + 40.0, anchor.y),
        );
        while overlaps_any(&occupied, x, y, node.w, node.h, None, 16.0) {
            y += 32.0;
        }
        node.x = snap(x);
        node.y = snap(y);
        columns.insert(rank, node.y + node.h + 40.0);
        occupied.push(node.clone());
    }
    if !columns.is_empty() {
        doc.agent_layout_anchor =
            Some([anchor_x, columns.values().copied().fold(origin_y, f64::max)]);
    }
    ids.iter().cloned().collect()
}

pub(super) fn push_down(
    doc: &mut WhiteboardDocument,
    grown: &str,
    plan_locked: &std::collections::HashSet<String>,
) -> Vec<String> {
    let Some(top) = doc.nodes.iter().find(|node| node.id == grown).cloned() else {
        return Vec::new();
    };
    let mut moved = Vec::new();
    let mut indexes = (0..doc.nodes.len()).collect::<Vec<_>>();
    indexes.sort_by(|&left, &right| doc.nodes[left].y.total_cmp(&doc.nodes[right].y));
    for idx in indexes {
        let node = &doc.nodes[idx];
        if node.id == grown
            || node.author_kind != WhiteboardAuthorKind::Agent
            || node.locked
            || node.size_locked
            || plan_locked.contains(&node.id)
            || node.group_id != top.group_id
            || node.y < top.y
            || node.x >= top.x + top.w
            || top.x >= node.x + node.w
            || node.y >= top.y + top.h + 16.0
        {
            continue;
        }
        let mut y = snap(top.y + top.h + 32.0);
        while overlaps_any(
            &doc.nodes,
            node.x,
            y,
            node.w,
            node.h,
            node.group_id.as_deref(),
            16.0,
        ) {
            y += 32.0;
        }
        doc.nodes[idx].y = y;
        moved.push(doc.nodes[idx].id.clone());
    }
    moved
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_small_notes_widens_long_lines_and_caps_checklists() {
        assert_eq!(
            estimate_size(WhiteboardNodeKind::Note, "Note", "One line", 0),
            (288.0, 160.0)
        );
        assert_eq!(
            estimate_size(WhiteboardNodeKind::Checklist, "Checklist", "", 24).1,
            640.0
        );
        assert_eq!(
            estimate_size(WhiteboardNodeKind::Note, "Note", &"long".repeat(60), 0).0,
            432.0
        );
        assert!(estimate_size(WhiteboardNodeKind::Note, "标题", &"任务".repeat(35), 0).0 > 288.0);
    }

    #[test]
    fn batch_ranks_follow_edges_and_growth_skips_size_locked_cards() {
        let card = |id: &str| {
            serde_json::from_value::<WhiteboardNode>(serde_json::json!({
                "id":id,"kind":"note","title":id,"x":0,"y":0,"w":288,"h":160,
                "author_kind":"agent","author_id":"fixture","created_at":0,"updated_at":0
            }))
            .unwrap()
        };
        let mut doc = WhiteboardDocument {
            nodes: vec![card("source"), card("target")],
            ..Default::default()
        };
        doc.edges.push(
            serde_json::from_value(serde_json::json!({
                "id":"edge","from_node_id":"source","to_node_id":"target","author_kind":"agent",
                "author_id":"fixture","created_at":0,"updated_at":0
            }))
            .unwrap(),
        );
        place_agent_batch(
            &mut doc,
            &BTreeSet::from(["source".into(), "target".into()]),
        );
        assert!(doc.nodes[1].x >= doc.nodes[0].x + doc.nodes[0].w);
        assert!(doc.agent_layout_anchor.is_some());
        doc.nodes[1].x = doc.nodes[0].x;
        doc.nodes[1].y = doc.nodes[0].y + 170.0;
        doc.nodes[1].size_locked = true;
        doc.nodes[0].h = 320.0;
        assert!(push_down(&mut doc, "source", &Default::default()).is_empty());
        doc.nodes[1].size_locked = false;
        assert_eq!(
            push_down(&mut doc, "source", &Default::default()),
            ["target"]
        );
        assert!(doc.nodes[1].y >= doc.nodes[0].y + doc.nodes[0].h);
    }
}
