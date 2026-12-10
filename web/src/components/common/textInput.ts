export const writingAssistantOptOut = {
  autoCorrect: "off",
  writingsuggestions: "false",
  "data-gramm": "false",
  "data-gramm_editor": "false",
  "data-enable-grammarly": "false",
} as const;

export const technicalInput = {
  ...writingAssistantOptOut,
  autoCapitalize: "off",
  spellCheck: false,
} as const;
