import { useChatStoreApi } from "../../store/chatStore";
import { useState } from "react";
import { MessageCircleQuestion } from "lucide-react";
import { MarkdownBlock } from "../common/MarkdownBlock";
import { Select } from "../common/FormControls";
import { api } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import type { ChatMessage, QuestionField, QuestionResponse } from "../../types/api";

export function UserQuestionCard({ message }: { message: ChatMessage }) {
  const [sending, setSending] = useState(false);
  const [validationError, setValidationError] = useState("");
  const chatStore = useChatStoreApi();
  const [savedValues] = useState(() => chatStore.getState().questionDrafts[message.id]?.values);
  const fields = Array.isArray(message.metadata.fields) ? message.metadata.fields as QuestionField[] : [];
  const [selectValues, setSelectValues] = useState<Record<string, string>>(() => {
    const initial: Record<string, string> = {};
    for (const field of fields) {
      if (field.choices.length || field.kind === "boolean") {
        initial[field.key] = savedValues?.[field.key] ?? String(field.default ?? "");
      }
    }
    return initial;
  });

  async function respond(response: QuestionResponse) {
    setSending(true);
    setValidationError("");
    try {
      const { message: updated } = await api.answerQuestion(message.session_id, message.id, response);
      chatStore.getState().handleWsEvent({ type: "chat.message_completed", message: updated });
    } catch (error) {
      reportInAppError(error);
    } finally {
      setSending(false);
    }
  }

  return (
    <article className="mx-auto max-w-[50rem] px-4 py-2 sm:px-6">
      <div className="space-y-3 rounded-[10px] border border-brand/25 bg-panel px-4 py-3 text-sm">
        <header className="flex items-center gap-2 text-xs font-semibold text-brand-ink">
          <MessageCircleQuestion aria-hidden="true" className="h-4 w-4 shrink-0" />
          @{message.sender_id} asks
        </header>
        <MarkdownBlock content={message.content} sessionId={message.session_id} />
        <form
          onChange={(event) => {
            const field = event.target;
            if ((field instanceof HTMLTextAreaElement || field instanceof HTMLInputElement)
                && fields.some((item) => item.key === field.name)) {
              chatStore.getState().setQuestionDraftValue(message.session_id, message.id, field.name, field.value);
            }
          }}
          onSubmit={(event) => {
            event.preventDefault();
            const missingRequired = fields.find(
              (field) =>
                field.required &&
                (field.choices.length > 0 || field.kind === "boolean") &&
                !(selectValues[field.key] ?? ""),
            );
            if (missingRequired) {
              setValidationError(`Please select an answer for “${missingRequired.label}”.`);
              return;
            }
            const data = new FormData(event.currentTarget);
            const content = Object.fromEntries(fields.flatMap((field) => {
              const value = data.get(field.key);
              if (typeof value !== "string" || value === "") return [];
              const answer = field.kind === "boolean" ? value === "true" : field.kind === "text" ? value : Number(value);
              return [[field.key, answer]];
            }));
            void respond({ action: "accept", content });
          }}
        >
          <fieldset disabled={sending} className="space-y-3">
            {fields.map((field, index) => {
              const id = `${message.id}-field-${index}`;
              const defaultValue = savedValues?.[field.key] ?? String(field.default ?? "");
              const isSelect = field.choices.length > 0 || field.kind === "boolean";
              const selectOptions = isSelect
                ? [
                    { value: "", label: "Choose an answer" },
                    ...(field.kind === "boolean"
                      ? [{ value: "true", label: "Yes" }, { value: "false", label: "No" }]
                      : field.choices.map((choice) => ({ value: choice.value, label: choice.label }))),
                  ]
                : [];
              return (
                <div key={field.key} className="space-y-1">
                  <label htmlFor={id} className="block text-xs font-medium text-ink-soft">{field.label}</label>
                  {field.description && <p className="whitespace-pre-wrap text-xs text-ink-muted">{field.description}</p>}
                  {isSelect ? (
                    <Select
                      id={id}
                      name={field.key}
                      required={field.required}
                      value={selectValues[field.key] ?? ""}
                      options={selectOptions}
                      onChange={(nextValue) => {
                        setValidationError("");
                        setSelectValues((prev) => ({ ...prev, [field.key]: nextValue }));
                        chatStore.getState().setQuestionDraftValue(message.session_id, message.id, field.key, nextValue);
                      }}
                    />
                  ) : field.kind === "text" ? (
                    <textarea
                      id={id}
                      name={field.key}
                      required={field.required}
                      defaultValue={defaultValue}
                      minLength={field.min_length ?? undefined}
                      maxLength={field.max_length ?? 4000}
                      rows={2}
                      className="mh-textarea"
                    />
                  ) : (
                    <input
                      id={id}
                      name={field.key}
                      type="number"
                      required={field.required}
                      defaultValue={defaultValue}
                      min={field.minimum ?? undefined}
                      max={field.maximum ?? undefined}
                      step={field.kind === "integer" ? 1 : "any"}
                      className="mh-input"
                    />
                  )}
                </div>
              );
            })}
            {validationError && <p role="alert" className="text-xs text-neg">{validationError}</p>}
            <div className="flex flex-wrap gap-2">
              <button type="submit" className="mh-btn-primary">
                {fields.length ? "Send answer" : "Confirm"}
              </button>
              <button type="button" className="settings-button" onClick={() => void respond({ action: "decline" })}>Decline</button>
              <button type="button" className="settings-button" onClick={() => void respond({ action: "cancel" })}>Cancel</button>
            </div>
          </fieldset>
        </form>
      </div>
    </article>
  );
}
