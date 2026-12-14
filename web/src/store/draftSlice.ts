import type { StoreApi } from "zustand";
import type { ChatMessage, ModelSelection, Session, SessionMember } from "../types/api";
import type { AppState } from "./useAppStore";

export type DraftSettings = Partial<Pick<Session,
  "isolation_mode" | "permission_policy" | "confirm_before_dispatch" | "guidance_mode" | "max_hops"
>> & { orchestrator_member?: string };

export function canChooseWorkspace(state: AppState) {
  if (!state.activeProjectId) return state.gitStatus?.git_available === true;
  const project = state.projects.find(item => item.id === state.activeProjectId);
  return !!project?.is_git_repo && project.kind !== "ssh";
}

export interface ComposerDraft {
  settings?: DraftSettings;
  text: string;
  quotes: Array<{ id: string; author: string; text: string; href?: string }>;
  images: Array<{ file: File; url: string }>;
  modelOverrides: Record<string, ModelSelection>;
  sending: boolean;
  pending?: { id: string; content: string; attachmentCount: number; preparing: boolean; uploadProgress?: number };
  retry?: { id: string; content: string; overrides: string; imageUrls: string[] };
}

export interface PendingDraftSession {
  session: Session;
  members: SessionMember[];
  defaultMaxHops: number;
}

interface QuestionDraft {
  customText?: Record<string, string>;
  sessionId: string;
  values: Record<string, string>;
}

export function discardResolvedQuestionDrafts(drafts: Record<string, QuestionDraft>, messages: ChatMessage[]) {
  const resolved = messages.filter((message) =>
    message.kind === "user_question" && message.metadata.question_state !== "pending" && drafts[message.id]
  );
  if (!resolved.length) return drafts;
  const updated = { ...drafts };
  for (const message of resolved) delete updated[message.id];
  return updated;
}

export const EMPTY_COMPOSER_DRAFT: ComposerDraft = {
  text: "", quotes: [], images: [], modelOverrides: {}, sending: false,
};

export function composerDraftKey(sessionId: string | undefined, projectId: string | null): string {
  return sessionId ?? "welcome:" + (projectId ?? "");
}

export function readComposerModelOverrides(key: string): Record<string, ModelSelection> {
  if (key.startsWith("welcome:")) return {};
  try {
    const values: unknown = JSON.parse(localStorage.getItem("mh_composer_models:" + key) ?? "{}");
    if (!values || typeof values !== "object") return {};
    return Object.fromEntries(Object.entries(values).flatMap(([member, selection]) => {
      if (!selection || typeof selection !== "object") return [];
      const { model, effort } = selection as Partial<ModelSelection>;
      if (typeof model !== "string" && typeof effort !== "string") return [];
      return [[member, {
        model: typeof model === "string" ? model : null,
        effort: typeof effort === "string" ? effort : null,
      }]];
    }));
  } catch { return {}; }
}

export function saveComposerModelOverrides(key: string, selections: Record<string, ModelSelection>) {
  if (key.startsWith("welcome:")) return;
  try {
    const storageKey = "mh_composer_models:" + key;
    const entries = Object.entries(selections).filter(([, choice]) => choice.model || choice.effort);
    if (entries.length) localStorage.setItem(storageKey, JSON.stringify(Object.fromEntries(entries)));
    else localStorage.removeItem(storageKey);
  } catch { /* Keep choices for the open workspace if browser storage is unavailable. */ }
}

export interface DraftSlice {
  composerDrafts: Record<string, ComposerDraft>;
  pendingDraftSessions: ReadonlyMap<string | null, PendingDraftSession>;
  questionDrafts: Record<string, QuestionDraft>;
  setQuestionDraftValue: (sessionId: string, questionId: string, field: string, value: string, custom?: boolean) => void;
  updateComposerDraft: (key: string, update: (draft: ComposerDraft) => Partial<ComposerDraft>) => void;
  composerFocusKey: string | null;
  insertComposerText: (text: string, prepend?: boolean, sessionId?: string) => void;
}

export function createDraftSlice(
  set: StoreApi<AppState>["setState"],
  get: StoreApi<AppState>["getState"],
): DraftSlice {
  return {
    composerDrafts: {},
    pendingDraftSessions: new Map(),
    questionDrafts: {},
    setQuestionDraftValue: (sessionId, questionId, field, value, custom) => set(state => {
      const draft = state.questionDrafts[questionId] ?? { sessionId, values: {} };
      const key = custom ? "customText" : "values";
      return { questionDrafts: {
        ...state.questionDrafts,
        [questionId]: { ...draft, [key]: { ...draft[key], [field]: value } },
      } };
    }),
    updateComposerDraft: (key, update) => set((state) => {
      const draft = state.composerDrafts[key] ?? { ...EMPTY_COMPOSER_DRAFT, modelOverrides: readComposerModelOverrides(key) };
      const patch = update(draft);
      if (patch.modelOverrides) saveComposerModelOverrides(key, patch.modelOverrides);
      return { composerDrafts: { ...state.composerDrafts, [key]: { ...draft, ...patch } } };
    }),
    composerFocusKey: null,
    insertComposerText: (text, prepend, sessionId) => {
      const state = get();
      const activeKey = composerDraftKey(state.activeSession?.id, state.activeProjectId);
      const key = sessionId ?? activeKey;
      state.updateComposerDraft(key, ({ text: draft }) => {
        if (prepend) {
          const prefix = text.trim();
          return draft.trim().split(/\s+/, 1)[0] === prefix ? {} : { text: `${prefix} ${draft.trimStart()}` };
        }
        const existing = draft.trimEnd();
        return { text: existing ? `${existing}\n${text}` : text };
      });
      if (key === activeKey) set({ composerFocusKey: key });
    },
  };
}
