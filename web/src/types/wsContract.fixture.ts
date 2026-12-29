import type { WsEvent } from "./api";

// Keep the literal valid JSON. mh-core reads the same data in ws_contract.rs.
export const contract = {
  "names": {
    "session.activity_updated": true,
    "git.check_updated": true,
    "chat.request_turns": true,
    "chat.message_created": true,
    "chat.message_delta": true,
    "chat.message_completed": true,
    "switch.dispatch_decided": true,
    "switch.consult_updated": true,
    "switch.activity_pill": true,
    "switch.hop_limit_paused": true,
    "member.status_changed": true,
    "trajectory.event": true,
    "trajectory.counters": true,
    "git.branch_updated": true,
    "git.conflict_escalated": true,
    "permission.requested": true,
    "permission.resolved": true,
    "quota.updated": true,
    "memory.job_curated": true,
    "memory.fact_updated": true,
    "activity.notification": true,
    "scheduled_job.notification": true,
    "session.updated": true,
    "session.base_status": true,
    "session.base_update_progress": true,
    "sketchboard.plan_updated": true,
    "session.deleted": true,
    "projects.changed": true,
    "session.roster_changed": true,
    "context.updated": true,
    "whiteboard.updated": true,
    "whiteboard.list_changed": true
  },
  "events": [
    {
      "type": "chat.request_turns",
      "session_id": "chat",
      "turns": {
        "child": {
          "request_id": "request",
          "handle": "codex",
          "status": "running",
          "helper": true,
          "callers": [{ "turn_id": "parent", "handle": "claude" }],
          "report_for": null,
          "reveal": false
        }
      }
    },
    {
      "type": "member.status_changed",
      "session_id": "chat",
      "handle": "codex",
      "status": "running_tool",
      "active_model": "model",
      "active_effort": null,
      "turn_id": "turn"
    },
    {
      "type": "permission.requested",
      "prompt": {
        "request_id": "request",
        "session_id": "chat",
        "member_handle": "codex",
        "turn_id": "turn",
        "tool_kind": "command",
        "title": "Run tests",
        "detail": "cargo test",
        "suggested_pattern": null,
        "options": [
          {
            "option_id": "once",
            "label": "Allow once",
            "kind": "allow_once"
          }
        ],
        "created_at": 123
      }
    },
    {
      "type": "git.branch_updated",
      "session_id": "chat",
      "integration_branch": "mh/chat/integration",
      "ahead_commits": 2,
      "diff_stat": {
        "files_changed": 1,
        "insertions": 3,
        "deletions": 1
      }
    },
    {
      "type": "switch.hop_limit_paused",
      "session_id": "chat",
      "chain_id": "chain",
      "hops_used": 6,
      "max_hops": 6,
      "pending_targets": [
        "codex"
      ],
      "handoff": [
        "msg",
        12
      ]
    },
    {
      "type": "trajectory.counters",
      "session_id": "chat",
      "turn_id": "turn",
      "tool_calls": 2,
      "file_edits": 1,
      "thoughts": 0
    }
  ]
} satisfies { names: Record<WsEvent["type"], true>; events: WsEvent[] };
