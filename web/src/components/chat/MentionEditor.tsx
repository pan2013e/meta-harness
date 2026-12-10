import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useRef,
} from "react";
import { Clipboard, Copy } from "lucide-react";
import { copyPlainText, readClipboard, selectionRangeWithin } from "../../desktop";
import { reportInAppError } from "../../inAppNotifications";
import { SESSION_ID, sessionReference } from "../../sessionReferences";
import { useAppStore } from "../../store/useAppStore";
import { writingAssistantOptOut } from "../common/textInput";
import { contextMenuLocation, useContextMenu } from "../common/ContextMenu";

export type SlashCommandKind = "workflow" | "action" | "skill";

export const DEFAULT_SLASH_COMMANDS: ReadonlyMap<string, SlashCommandKind> = new Map([
  ["plan", "workflow"],
  ["review", "workflow"],
  ["test", "workflow"],
  ["fix", "workflow"],
  ["compact", "action"],
  ["diff", "action"],
  ["shell", "action"],
  ["memory", "action"],
  ["whiteboard", "action"],
  ["sketchboard", "action"],
  ["btw", "action"],
  ["side", "action"],
  ["new", "action"],
  ["archive", "action"],
]);

export interface MentionEditorHandle {
  focus: () => void;
  insertMention: (handle: string) => void;
  insertSlash: (command: string) => void;
}

interface MentionEditorProps {
  value: string;
  validHandles: Set<string>;
  slashCommands?: ReadonlyMap<string, SlashCommandKind>;
  placeholder?: string;
  disabled?: boolean;
  onChange: (nextValue: string) => void;
  onMentionQuery: (query: string | null) => void;
  onSlashQuery?: (query: string | null) => void;
  onPasteImages?: (files: File[]) => void;
  onDropFiles?: (files: File[]) => void;
  onPasteError?: (message: string) => void;
  onKeyDown?: (event: React.KeyboardEvent<HTMLDivElement>) => void;
}

/**
 * Serializes a contentEditable subtree containing atomic `data-mention` and
 * `data-slash` pills back into plain text (preserving `@handle` and `/command`).
 */
export function serializeMentionDom(root: ParentNode): string {
  const walk = (node: Node): string => {
    if (node.nodeType === 3) {
      return (node.textContent ?? "").replace(/\u200B/g, "");
    }
    if (node.nodeType !== 1) return "";
    const el = node as HTMLElement;
    if (el.dataset.sessionId) return el.dataset.sessionId;
    const mention = el.dataset?.mention;
    if (mention) {
      return `@${mention}`;
    }
    const slash = el.dataset?.slash;
    if (slash) {
      return `/${slash}`;
    }
    if (el.tagName === "BR") {
      return "\n";
    }
    let inner = "";
    const children = el.childNodes;
    for (let i = 0; i < children.length; i++) {
      inner += walk(children[i]);
    }
    if (el.tagName === "DIV" || el.tagName === "P") {
      if (el.previousSibling && !inner.startsWith("\n")) {
        return `\n${inner}`;
      }
    }
    return inner;
  };

  let raw = "";
  for (let i = 0; i < root.childNodes.length; i++) {
    raw += walk(root.childNodes[i]);
  }
  const last = root.lastChild;
  const literalBreak = last instanceof HTMLElement && last.dataset.composerBreak === "true";
  const normalized = raw.replace(/\r/g, "");
  return literalBreak ? normalized : normalized.replace(/\n$/, "");
}

/**
 * Detects an open `@prefix` mention token immediately preceding the caret,
 * returning `null` if none is active.
 */
export function findActiveMentionTrigger(textBeforeCaret: string): string | null {
  const clean = textBeforeCaret.replace(/\u200B/g, "");
  const m = clean.match(/(?:^|\s)@([a-zA-Z0-9_-]*)$/);
  return m ? m[1].toLowerCase() : null;
}

/**
 * Detects an open `/prefix` slash-command token immediately preceding the caret,
 * returning `null` if none is active.
 */
export function findActiveSlashTrigger(textBeforeCaret: string): string | null {
  const clean = textBeforeCaret.replace(/\u200B/g, "");
  const m = clean.match(/(?:^|\s)\/([a-zA-Z0-9_-]*)$/);
  return m ? m[1].toLowerCase() : null;
}

function makePillElement(handle: string, doc: Document): HTMLSpanElement {
  const span = doc.createElement("span");
  span.contentEditable = "false";
  span.spellcheck = false;
  span.dataset.mention = handle;
  span.className =
    "inline-flex items-center gap-0.5 align-baseline mx-0.5 px-1.5 py-0.2 rounded-md bg-brand-soft border border-brand/35 text-brand-ink font-mono text-sm font-semibold select-none";
  span.appendChild(doc.createTextNode(`@${handle}`));

  const btn = doc.createElement("button");
  btn.type = "button";
  btn.tabIndex = -1;
  btn.setAttribute("aria-label", `Remove @${handle}`);
  btn.dataset.removeMention = handle;
  btn.className =
    "ml-0.5 text-brand-ink/70 hover:text-ink leading-none cursor-pointer focus:outline-none";
  btn.textContent = "×";
  span.appendChild(btn);

  return span;
}

function makeSlashPillElement(
  command: string,
  kind: SlashCommandKind,
  doc: Document
): HTMLSpanElement {
  const span = doc.createElement("span");
  span.contentEditable = "false";
  span.spellcheck = false;
  span.dataset.slash = command;
  span.dataset.slashKind = kind;
  span.className =
    kind === "workflow"
      ? "inline-flex items-center gap-0.5 align-baseline mx-0.5 px-1.5 py-0.2 rounded-md bg-pos-soft border border-pos/35 text-pos font-mono text-sm font-semibold select-none"
      : kind === "skill"
        ? "inline-flex items-center gap-0.5 align-baseline mx-0.5 px-1.5 py-0.2 rounded-md bg-skill-soft border border-skill/35 text-skill font-mono text-sm font-semibold select-none"
        : "inline-flex items-center gap-0.5 align-baseline mx-0.5 px-1.5 py-0.2 rounded-md bg-warn-soft border border-warn/35 text-warn font-mono text-sm font-semibold select-none";
  span.appendChild(doc.createTextNode(`/${command}`));

  const btn = doc.createElement("button");
  btn.type = "button";
  btn.tabIndex = -1;
  btn.setAttribute("aria-label", `Remove /${command}`);
  btn.dataset.removeSlash = command;
  btn.className =
    kind === "workflow"
      ? "ml-0.5 text-pos/75 hover:text-ink leading-none cursor-pointer focus:outline-none"
      : kind === "skill"
        ? "ml-0.5 text-skill/75 hover:text-ink leading-none cursor-pointer focus:outline-none"
        : "ml-0.5 text-warn/75 hover:text-ink leading-none cursor-pointer focus:outline-none";
  btn.textContent = "×";
  span.appendChild(btn);

  return span;
}

function inlineCodeMatches(text: string) {
  return text.matchAll(/(?<!`)`[^`\n]+`(?!`)/g);
}

function makeCodeSpan(text: string, doc: Document) {
  const span = doc.createElement("span");
  span.dataset.composerCode = "";
  span.spellcheck = false;
  span.textContent = text;
  return span;
}

function markCodeAtCaret(editor: HTMLElement) {
  const doc = editor.ownerDocument;
  const selection = doc.getSelection();
  if (!selection?.isCollapsed || selection.anchorNode?.nodeType !== Node.TEXT_NODE) return;
  const node = selection.anchorNode as Text;
  if (!editor.contains(node)) return;
  const wrapper = node.parentElement?.closest("[data-composer-code]");
  const code = [...inlineCodeMatches(node.data)];
  if (!wrapper && !code.length) return;
  if (wrapper && (wrapper.firstChild !== node || wrapper.lastChild !== node)) return;
  if (wrapper && code[0]?.[0] === node.data) return;
  const offset = selection.anchorOffset;
  const parts: { text: Text; end: number }[] = [];
  const fragment = doc.createDocumentFragment();
  const append = (value: string, start: number, inlineCode: boolean) => {
    const text = doc.createTextNode(value);
    if (inlineCode) {
      const span = makeCodeSpan("", doc);
      span.appendChild(text);
      fragment.appendChild(span);
    } else {
      fragment.appendChild(text);
    }
    parts.push({ text, end: start + value.length });
  };
  let last = 0;
  for (const match of code) {
    if (match.index > last) append(node.data.slice(last, match.index), last, false);
    append(match[0], match.index, true);
    last = match.index + match[0].length;
  }
  // Leave a plain text node after a closing backtick for subsequent prose.
  append(node.data.slice(last), last, false);
  (wrapper ?? node).replaceWith(fragment);
  const target = parts.find((part) => offset < part.end) ?? parts[parts.length - 1];
  selection.collapse(target.text, Math.max(0, offset - (target.end - target.text.length)));
}

function buildFragmentFromValue(
  text: string,
  validHandles: Set<string>,
  slashCommands: ReadonlyMap<string, SlashCommandKind>,
  doc: Document
): DocumentFragment {
  const frag = doc.createDocumentFragment();
  if (!text) return frag;

  const lines = text.split("\n");
  const lowerToCanonical = new Map<string, string>();
  for (const h of validHandles) {
    lowerToCanonical.set(h.toLowerCase(), h);
  }

  lines.forEach((line, lineIdx) => {
    if (lineIdx > 0) {
      const br = doc.createElement("br");
      br.dataset.composerBreak = "true";
      frag.appendChild(br);
    }
    if (/^[ \t]*>/.test(line)) {
      frag.appendChild(doc.createTextNode(line));
      return;
    }
    const appendProse = (line: string) => {
      const regex = /(^|[^a-zA-Z0-9_@/-])([@/][a-zA-Z0-9_-]+|s_[0-9a-f]{10})(?=$|[\s.,!?;:)\]])/g;
      let last = 0;
      let match: RegExpExecArray | null;
      while ((match = regex.exec(line)) !== null) {
        const prefix = match[1];
        const token = match[2];
        const sigil = token[0];
        const rawToken = token.slice(1);
        let pill: HTMLSpanElement | null = null;
        if (sigil === "@") {
          const canonical = lowerToCanonical.get(rawToken.toLowerCase());
          if (canonical) pill = makePillElement(canonical, doc);
        } else if (sigil === "/") {
          const lowerCmd = rawToken.toLowerCase();
          const kind = slashCommands.get(lowerCmd);
          if (kind) pill = makeSlashPillElement(lowerCmd, kind, doc);
        } else if (SESSION_ID.test(token)) {
          pill = doc.createElement("span");
          pill.contentEditable = "false";
          pill.spellcheck = false;
          pill.dataset.sessionId = token;
          pill.className = "inline rounded-md bg-brand-soft px-1.5 text-brand-ink";
          pill.textContent = token;
          pill.title = token;
          const reference = pill;
          void sessionReference(token).then((session) => { reference.textContent = session.title; })
            .catch(() => undefined);
        }
        if (!pill) continue;
        const tokenStart = match.index + prefix.length;
        if (tokenStart > last) {
          frag.appendChild(doc.createTextNode(line.slice(last, tokenStart)));
        }
        frag.appendChild(pill);
        last = match.index + match[0].length;
      }
      if (last < line.length) {
        frag.appendChild(doc.createTextNode(line.slice(last)));
      }
    };
    let last = 0;
    for (const match of inlineCodeMatches(line)) {
      appendProse(line.slice(last, match.index));
      frag.appendChild(makeCodeSpan(match[0], doc));
      last = match.index + match[0].length;
    }
    appendProse(line.slice(last));
  });

  return frag;
}

export const MentionEditor = forwardRef<MentionEditorHandle, MentionEditorProps>(
  function MentionEditor(
    {
      value,
      validHandles,
      slashCommands = DEFAULT_SLASH_COMMANDS,
      placeholder,
      disabled = false,
      onChange,
      onMentionQuery,
      onSlashQuery,
      onPasteImages,
      onDropFiles,
      onPasteError,
      onKeyDown,
    },
    ref
  ) {
    const checkMessageSpelling = useAppStore((state) => state.checkMessageSpelling);
    const editorRef = useRef<HTMLDivElement | null>(null);
    const lastEmittedRef = useRef<string | null>(null);
    const composing = useRef(false);

    const placeCaretAtEnd = useCallback((el: HTMLElement) => {
      const sel = window.getSelection();
      if (!sel) return;
      const range = el.ownerDocument.createRange();
      range.selectNodeContents(el);
      range.collapse(false);
      sel.removeAllRanges();
      sel.addRange(range);
    }, []);

    // Sync external value changes (send clear, starter prompt insert, error restore) without disrupting typing.
    useEffect(() => {
      const el = editorRef.current;
      if (!el || composing.current) return;
      if (value === lastEmittedRef.current) {
        return;
      }
      lastEmittedRef.current = value;
      el.innerHTML = "";
      if (value) {
        el.appendChild(
          buildFragmentFromValue(value, validHandles, slashCommands, el.ownerDocument)
        );
        if (document.activeElement === el) {
          placeCaretAtEnd(el);
        }
      }
    }, [value, validHandles, slashCommands, placeCaretAtEnd]);

    const updateTrigger = useCallback(() => {
      const el = editorRef.current;
      if (!el) return;
      const sel = window.getSelection();
      if (!sel || sel.rangeCount === 0 || !sel.isCollapsed) {
        onMentionQuery(null);
        onSlashQuery?.(null);
        return;
      }
      const range = sel.getRangeAt(0);
      if (
        range.startContainer.nodeType === 3 &&
        el.contains(range.startContainer) &&
        !range.startContainer.parentElement?.closest("[data-composer-code]")
      ) {
        const before = (range.startContainer.textContent ?? "").slice(
          0,
          range.startOffset
        );
        const mentionQ = findActiveMentionTrigger(before);
        const slashQ = mentionQ === null ? findActiveSlashTrigger(before) : null;
        onMentionQuery(mentionQ);
        onSlashQuery?.(slashQ);
      } else {
        onMentionQuery(null);
        onSlashQuery?.(null);
      }
    }, [onMentionQuery, onSlashQuery]);

    useEffect(() => {
      const selectionChanged = () => { if (!composing.current) updateTrigger(); };
      document.addEventListener("selectionchange", selectionChanged);
      return () => document.removeEventListener("selectionchange", selectionChanged);
    }, [updateTrigger]);

    const emitCurrent = useCallback(() => {
      const el = editorRef.current;
      if (!el) return;
      if (checkMessageSpelling) markCodeAtCaret(el);
      const serialized = serializeMentionDom(el);
      lastEmittedRef.current = serialized;
      onChange(serialized);
      updateTrigger();
    }, [checkMessageSpelling, onChange, updateTrigger]);

    const replaceTriggerWithPill = useCallback(
      (kind: "mention" | "slash", token: string, trailingText = " ") => {
        const el = editorRef.current;
        if (!el) return;
        const doc = el.ownerDocument;
        const sel = window.getSelection();
        const pill =
          kind === "mention"
            ? makePillElement(token, doc)
            : makeSlashPillElement(
                token,
                slashCommands.get(token.toLowerCase()) ?? "workflow",
                doc
              );

        let inserted = false;
        if (sel && sel.rangeCount > 0) {
          const range = sel.getRangeAt(0);
          if (
            range.startContainer.nodeType === 3 &&
            el.contains(range.startContainer)
          ) {
            const textNode = range.startContainer as Text;
            const before = textNode.data.slice(0, range.startOffset);
            const triggerMatch =
              kind === "mention"
                ? before.match(/(^|\s)@([a-zA-Z0-9_-]*)$/)
                : before.match(/(^|\s)\/([a-zA-Z0-9_-]*)$/);
            if (triggerMatch) {
              const prefixLen = triggerMatch[1].length;
              const startIdx = before.length - triggerMatch[0].length + prefixLen;
              const leftStr = before.slice(0, startIdx);
              const rightStr = textNode.data.slice(range.startOffset);
              const parent = textNode.parentNode;
              if (parent) {
                const afterNode = doc.createTextNode(
                  rightStr.startsWith(" ") || !trailingText
                    ? rightStr
                    : `${trailingText}${rightStr}`
                );
                if (leftStr) {
                  textNode.data = leftStr;
                  parent.insertBefore(pill, textNode.nextSibling);
                } else {
                  parent.replaceChild(pill, textNode);
                }
                parent.insertBefore(afterNode, pill.nextSibling);
                const newRange = doc.createRange();
                const caretOffset =
                  afterNode.data.startsWith(" ") && trailingText === " " ? 1 : 0;
                newRange.setStart(afterNode, caretOffset);
                newRange.collapse(true);
                sel.removeAllRanges();
                sel.addRange(newRange);
                inserted = true;
              }
            }
          }
        }

        if (!inserted) {
          updateTrigger();
          return;
        }

        el.focus();
        emitCurrent();
        onMentionQuery(null);
        onSlashQuery?.(null);
      },
      [emitCurrent, onMentionQuery, onSlashQuery, slashCommands, updateTrigger]
    );

    useImperativeHandle(
      ref,
      () => ({
        focus: () => editorRef.current?.focus(),
        insertMention: (handle: string) => replaceTriggerWithPill("mention", handle, " "),
        insertSlash: (command: string) => replaceTriggerWithPill("slash", command, " "),
      }),
      [replaceTriggerWithPill]
    );

    const handleClick = (e: React.MouseEvent<HTMLDivElement>) => {
      const target = e.target as HTMLElement;
      const removeMention = target.closest<HTMLElement>("[data-remove-mention]");
      const removeSlash = target.closest<HTMLElement>("[data-remove-slash]");
      if (removeMention || removeSlash) {
        e.preventDefault();
        e.stopPropagation();
        const pill = target.closest<HTMLElement>("[data-mention], [data-slash]");
        if (pill) {
          pill.remove();
          emitCurrent();
          editorRef.current?.focus();
        }
      }
    };

    const handleLocalKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
      if (composing.current || e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
      const el = editorRef.current;
      const isPill = (n: HTMLElement | undefined | null) =>
        Boolean(n?.dataset?.mention || n?.dataset?.slash || n?.dataset?.sessionId);

      if (el && (e.key === "Backspace" || e.key === "Delete")) {
        const sel = window.getSelection();
        if (sel && sel.rangeCount > 0 && sel.isCollapsed) {
          const range = sel.getRangeAt(0);
          let targetPill: HTMLElement | null = null;
          if (e.key === "Backspace") {
            if (range.startContainer === el && range.startOffset > 0) {
              const prev = el.childNodes[range.startOffset - 1] as HTMLElement | undefined;
              if (isPill(prev)) targetPill = prev ?? null;
            } else if (
              range.startContainer.nodeType === 3 &&
              range.startOffset === 0
            ) {
              const prev = range.startContainer.previousSibling as HTMLElement | null;
              if (isPill(prev)) targetPill = prev;
            }
          } else if (e.key === "Delete") {
            if (range.startContainer === el && range.startOffset < el.childNodes.length) {
              const next = el.childNodes[range.startOffset] as HTMLElement | undefined;
              if (isPill(next)) targetPill = next ?? null;
            } else if (
              range.startContainer.nodeType === 3 &&
              range.startOffset === (range.startContainer.textContent?.length ?? 0)
            ) {
              const next = range.startContainer.nextSibling as HTMLElement | null;
              if (isPill(next)) targetPill = next;
            }
          }
          if (targetPill) {
            e.preventDefault();
            targetPill.remove();
            emitCurrent();
            return;
          }
        }
      }

      if (e.key === " " && el) {
        const sel = window.getSelection();
        if (sel && sel.rangeCount > 0 && sel.isCollapsed) {
          const range = sel.getRangeAt(0);
          if (range.startContainer.nodeType === 3 && el.contains(range.startContainer) &&
            !range.startContainer.parentElement?.closest("[data-composer-code]")) {
            const before = (range.startContainer.textContent ?? "").slice(
              0,
              range.startOffset
            );
            const trig = findActiveMentionTrigger(before);
            if (trig) {
              const matched = Array.from(validHandles).find(
                (h) => h.toLowerCase() === trig
              );
              if (matched) {
                e.preventDefault();
                replaceTriggerWithPill("mention", matched, " ");
                return;
              }
            }
            const slashTrig = findActiveSlashTrigger(before);
            if (slashTrig && slashCommands.has(slashTrig)) {
              e.preventDefault();
              replaceTriggerWithPill("slash", slashTrig, " ");
              return;
            }
          }
        }
      }

      onKeyDown?.(e);
    };

    const insertPlainText = (plain: string, range: Range | null) => {
      const editor = editorRef.current;
      if (!plain || !editor || disabled) return;
      const doc = editor.ownerDocument;
      const selection = doc.getSelection();
      const fragment = buildFragmentFromValue(plain.replace(/\r\n?/g, "\n"), validHandles, slashCommands, doc);
      const lastNode = fragment.lastChild;
      if (range && editor.contains(range.startContainer) && editor.contains(range.endContainer)) {
        range.deleteContents();
        range.insertNode(fragment);
      } else {
        editor.appendChild(fragment);
      }
      if (selection && lastNode) {
        const after = doc.createRange();
        after.setStartAfter(lastNode);
        after.collapse(true);
        selection.removeAllRanges();
        selection.addRange(after);
      }
      emitCurrent();
    };

    const handlePaste = (event: React.ClipboardEvent<HTMLDivElement>) => {
      event.preventDefault();
      const images = Array.from(event.clipboardData.files ?? []).filter((file) => file.type.startsWith("image/"));
      if (!images.length) {
        for (const item of Array.from(event.clipboardData.items ?? [])) {
          if (item.kind === "file" && item.type.startsWith("image/")) {
            const file = item.getAsFile();
            if (file) images.push(file);
          }
        }
      }
      if (images.length && onPasteImages) {
        onPasteImages(images);
        return;
      }
      const text = event.clipboardData.getData("text/plain");
      if (text) insertPlainText(text, selectionRangeWithin(event.currentTarget));
    };

    const { openMenu, contextMenu } = useContextMenu("Composer actions");
    const handleTextMenu = (event: React.MouseEvent<HTMLDivElement>) => {
      event.preventDefault();
      const editor = event.currentTarget;
      const range = selectionRangeWithin(editor)?.cloneRange() ?? null;
      const selected = range && !range.collapsed ? serializeMentionDom(range.cloneContents()) : "";
      openMenu(contextMenuLocation(event, editor), [
        { label: "Copy", icon: Copy, disabled: !selected, action: () => void copyPlainText(selected).catch(reportInAppError) },
        {
          label: "Paste", icon: Clipboard, disabled,
          action: () => void (onPasteImages ? readClipboard(true) : readClipboard()).then((data) => {
            if (editorRef.current !== editor || editor.getAttribute("contenteditable") !== "true") return;
            editor.focus();
            if (typeof data === "string") {
              if (data) insertPlainText(data, range);
            } else {
              onPasteImages?.([data]);
            }
          }).catch((error: unknown) => {
            if (onPasteError) onPasteError(error instanceof Error ? error.message : "Could not read the clipboard.");
            else reportInAppError(error);
          }),
        },
      ]);
    };

    const isEmpty = value.length === 0;

    return (
      <div className="mention-editor relative min-h-[46px] max-h-[180px] overflow-y-auto">
        {isEmpty && placeholder && (
          <div
            aria-hidden="true"
            className="editor-placeholder pointer-events-none absolute inset-0 text-sm leading-relaxed text-ink-muted select-none"
          >
            {placeholder}
          </div>
        )}
        <div
          ref={editorRef}
          role="textbox"
          enterKeyHint="enter"
          aria-multiline="true"
          aria-label="Message group chat"
          {...writingAssistantOptOut}
          spellCheck={checkMessageSpelling}
          contentEditable={!disabled}
          suppressContentEditableWarning
          onInput={() => { if (!composing.current) emitCurrent(); }}
          onCompositionStart={() => { composing.current = true; }}
          onCompositionEnd={() => { composing.current = false; emitCurrent(); }}
          onClick={(event) => { handleClick(event); updateTrigger(); }}
          onBlur={() => { onMentionQuery(null); onSlashQuery?.(null); }}
          onContextMenu={(event) => { if (!checkMessageSpelling && !window.matchMedia?.("(pointer: coarse)").matches) handleTextMenu(event); }}
          onKeyDown={handleLocalKeyDown}
          onPaste={handlePaste}
          onDragOver={(event) => {
            if (event.dataTransfer.types.includes("Files")) {
              event.preventDefault();
              event.dataTransfer.dropEffect = disabled ? "none" : "copy";
            }
          }}
          onDrop={(event) => {
            event.preventDefault();
            if (disabled) return;
            const files = Array.from(event.dataTransfer.files);
            if (files.length && onDropFiles) { onDropFiles(files); return; }
            const images = files.filter((file) => file.type.startsWith("image/"));
            if (images.length && onPasteImages) {
              onPasteImages(images);
            } else if (!event.dataTransfer.files.length) {
              insertPlainText(event.dataTransfer.getData("text/plain"), selectionRangeWithin(event.currentTarget));
            }
          }}
          className="min-h-[46px] w-full bg-transparent text-sm leading-relaxed text-ink focus:outline-none whitespace-pre-wrap break-words"
        />
        {contextMenu}
      </div>
    );
  }
);
