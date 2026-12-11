import { useEffect } from "react";
import { Clipboard, Copy, Scissors } from "lucide-react";
import { copyPlainText, readClipboard } from "../../desktop";
import { reportInAppError } from "../../inAppNotifications";
import { contextMenuLocation, useContextMenu } from "./ContextMenu";

const textInputTypes = new Set(["text", "search", "url", "tel", "email", "password", "number"]);

export function InputContextMenu() {
  const { openMenu, contextMenu } = useContextMenu("Text field actions");

  useEffect(() => {
    const showMenu = (event: MouseEvent) => {
      if (window.matchMedia?.("(pointer: coarse)").matches) return;
      const field = event.target;
      if (event.defaultPrevented || !(field instanceof HTMLTextAreaElement ||
          (field instanceof HTMLInputElement && textInputTypes.has(field.type))) ||
          field.disabled || field.closest(".xterm, .monaco-editor")) return;
      event.preventDefault();
      const { value, selectionStart, selectionEnd } = field;
      const selection = selectionStart === null || selectionEnd === null ? "" : value.slice(selectionStart, selectionEnd);
      const privateField = field instanceof HTMLInputElement && field.type === "password";
      const replaceSelection = (text: string) => {
        if (!field.isConnected || field.disabled || field.readOnly || field.value !== value) return;
        field.focus();
        if (selectionStart !== null && selectionEnd !== null) field.setSelectionRange(selectionStart, selectionEnd);
        if (field.ownerDocument.execCommand?.(text ? "insertText" : "delete", false, text)) return;
        if (selectionStart !== null && selectionEnd !== null) {
          field.setRangeText(text, selectionStart, selectionEnd, "end");
          field.dispatchEvent(new Event("input", { bubbles: true }));
        }
      };
      openMenu(contextMenuLocation(event, field), [
        { label: "Cut", icon: Scissors, disabled: privateField || field.readOnly || !selection,
          action: () => void copyPlainText(selection).then(() => replaceSelection("")).catch(reportInAppError) },
        { label: "Copy", icon: Copy, disabled: privateField || !selection,
          action: () => void copyPlainText(selection).catch(reportInAppError) },
        { label: "Paste", icon: Clipboard, disabled: field.readOnly,
          action: () => void readClipboard().then((text) => { if (text) replaceSelection(text); }).catch(reportInAppError) },
      ]);
    };
    document.addEventListener("contextmenu", showMenu);
    // Component and text-field menus handle the event before it bubbles to the window.
    const suppressBrowserMenu = (event: MouseEvent) => {
      if (event.defaultPrevented) return;
      if (event.target instanceof Element && event.target.closest('a[href], [contenteditable="true"][spellcheck="true"]')) return;
      const touch = "pointerType" in event ? event.pointerType === "touch" : window.matchMedia?.("(pointer: coarse)").matches;
      if (touch && event.target instanceof Element && (event.target.closest("input, textarea, [contenteditable=true]") ||
        document.getSelection()?.isCollapsed === false)) return;
      event.preventDefault();
    };
    window.addEventListener("contextmenu", suppressBrowserMenu);
    return () => {
      document.removeEventListener("contextmenu", showMenu);
      window.removeEventListener("contextmenu", suppressBrowserMenu);
    };
  }, [openMenu]);

  return contextMenu;
}
