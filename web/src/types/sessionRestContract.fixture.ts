import type { CreateSessionRequest, PatchSessionRequest, Session, SessionMember } from "./api";

type SessionContractResponse = {
  session: Partial<Session>;
  members?: Partial<SessionMember>[];
};

// Keep the literal valid JSON. mh-server reads it in session_rest_contract.rs.
// The Rust fixture uses a local project, one mock adapter and a generated board ID.
export const sessionRestContract = {
  "create": [
    { "name": "omitted fields use defaults", "request": {}, "response": "defaults" },
    {
      "name": "null fields use defaults",
      "request": {
        "title": null,
        "orchestrator_member": null,
        "confirm_before_dispatch": null,
        "isolation_mode": null,
        "permission_policy": null,
        "members": null
      },
      "response": "defaults"
    },
    {
      "name": "explicit values override defaults",
      "request": {
        "title": "  Selected session  ",
        "orchestrator_member": "reviewer",
        "confirm_before_dispatch": true,
        "isolation_mode": "shared_cwd",
        "permission_policy": "approve_for_me",
        "members": [
          {
            "handle": "reviewer",
            "adapter_id": "fixture",
            "display_name": null,
            "role": null,
            "persona_prompt": null,
            "active_model": null,
            "active_effort": null
          }
        ]
      },
      "response": "explicit"
    },
    { "name": "an empty roster stays empty", "request": { "members": [] }, "response": "empty" }
  ],
  "patch": [
    {
      "name": "explicit values update settings",
      "request": {
        "title": "Patched session",
        "orchestrator_member": "fixture",
        "confirm_before_dispatch": true,
        "max_hops": 3,
        "permission_policy": "approve_for_me",
        "pinned": true,
        "guidance_mode": "interrupt",
        "check_command_override": " echo fixture ",
        "workspace_backend_override": "native",
        "active_whiteboard_id": "fixture-board"
      },
      "response": "patched"
    },
    { "name": "omitted fields preserve existing settings", "request": {}, "response": "patched" },
    {
      "name": "null scalars preserve existing settings",
      "request": {
        "title": null,
        "confirm_before_dispatch": null,
        "max_hops": null,
        "permission_policy": null,
        "archived": null,
        "pinned": null,
        "guidance_mode": null
      },
      "response": "patched"
    },
    {
      "name": "null overrides clear existing settings",
      "request": {
        "orchestrator_member": null,
        "check_command_override": null,
        "workspace_backend_override": null,
        "active_whiteboard_id": null
      },
      "response": "cleared"
    },
    {
      "name": "explicit false values update flags and a member can be restored",
      "request": { "confirm_before_dispatch": false, "pinned": false, "archived": false, "orchestrator_member": "fixture" },
      "response": "falseFlags"
    }
  ],
  "responses": {
    "defaults": {
      "session": {
        "title": "New session",
        "orchestrator_member": "fixture",
        "confirm_before_dispatch": false,
        "isolation_mode": "shared_cwd",
        "max_hops": 9,
        "permission_policy": "require_approval",
        "archived_at": null,
        "pinned": false,
        "guidance_mode": "queue",
        "check_command_override": null,
        "workspace_backend_override": null,
        "active_whiteboard_id": null
      },
      "members": [{ "handle": "fixture", "adapter_id": "fixture", "role": "both" }]
    },
    "explicit": {
      "session": {
        "title": "Selected session",
        "orchestrator_member": "reviewer",
        "confirm_before_dispatch": true,
        "isolation_mode": "shared_cwd",
        "max_hops": 9,
        "permission_policy": "approve_for_me"
      },
      "members": [{
        "handle": "reviewer", "adapter_id": "fixture", "display_name": "Fixture Agent", "role": "both",
        "persona_prompt": "", "active_model": null, "active_effort": null
      }]
    },
    "empty": { "session": { "orchestrator_member": null }, "members": [] },
    "patched": {
      "session": {
        "title": "Patched session",
        "orchestrator_member": "fixture",
        "confirm_before_dispatch": true,
        "max_hops": 3,
        "permission_policy": "approve_for_me",
        "archived_at": null,
        "pinned": true,
        "guidance_mode": "interrupt",
        "check_command_override": "echo fixture",
        "workspace_backend_override": "native",
        "active_whiteboard_id": "fixture-board"
      }
    },
    "cleared": {
      "session": {
        "title": "Patched session",
        "orchestrator_member": null,
        "confirm_before_dispatch": true,
        "max_hops": 3,
        "permission_policy": "approve_for_me",
        "archived_at": null,
        "pinned": true,
        "guidance_mode": "interrupt",
        "check_command_override": null,
        "workspace_backend_override": null,
        "active_whiteboard_id": null
      }
    },
    "falseFlags": {
      "session": { "confirm_before_dispatch": false, "pinned": false, "archived_at": null, "orchestrator_member": "fixture" }
    }
  }
} satisfies {
  create: { name: string; request: CreateSessionRequest; response: string }[];
  patch: { name: string; request: PatchSessionRequest; response: string }[];
  responses: Record<string, SessionContractResponse>;
};
