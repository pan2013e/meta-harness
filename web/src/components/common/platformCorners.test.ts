import { describe, expect, it } from "vitest";
import ts from "typescript";

const components = import.meta.glob<string>("../../**/*.tsx", {
  eager: true,
  query: "?raw",
  import: "default",
});

describe("platform corner roles", () => {
  it("uses semantic tokens for controls and dialogs", () => {
    const mismatches: string[] = [];
    for (const [path, source] of Object.entries(components)) {
      if (path.endsWith(".test.tsx")) continue;
      const tree = ts.createSourceFile(path, source, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
      const visit = (node: ts.Node) => {
        if (ts.isJsxOpeningElement(node) || ts.isJsxSelfClosingElement(node)) {
          const tag = node.tagName.getText(tree);
          const attrs = node.attributes.properties.filter(ts.isJsxAttribute);
          const classes = attrs.find((attr) => attr.name.getText(tree) === "className")?.getText(tree) ?? "";
          const type = attrs.find((attr) => attr.name.getText(tree) === "type")?.initializer?.getText(tree);
          const role = attrs.find((attr) => attr.name.getText(tree) === "role")?.initializer?.getText(tree);
          const control = /^(button|Button|IconButton|input|select|textarea)$/.test(tag) || role === '"tab"';
          const expected = tag === "ModalDialog" || tag === "dialog" ? "rounded-2xl"
            : control && type !== '"checkbox"' && type !== '"radio"' ? "rounded-md" : undefined;
          const radii = classes.match(/\brounded(?:-(?:\[[^\]]*\]|[\w-]+))?(?![\w-])/g) ?? [];
          for (const radius of radii) {
            if (radius.startsWith("rounded-[") || (expected && radius !== expected && radius !== "rounded-none")) {
              const line = tree.getLineAndCharacterOfPosition(node.getStart(tree)).line + 1;
              mismatches.push(`${path}:${line} ${tag} uses ${radius}`);
            }
          }
        }
        ts.forEachChild(node, visit);
      };
      visit(tree);
    }
    expect(mismatches).toEqual([]);
  });
});
