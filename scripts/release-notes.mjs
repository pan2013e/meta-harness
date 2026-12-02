import { readFileSync } from "node:fs";

const read = (file) => readFileSync(new URL("../" + file, import.meta.url), "utf8");
const { version } = JSON.parse(read("web/package.json"));
if (process.argv[2] !== "v" + version) throw new Error("Tag must match the workspace version.");
const changelog = read("CHANGELOG.md").replaceAll("\r\n", "\n");
const sections = changelog.split(/^## /m).slice(1);
const notesFor = (heading) => sections.find((s) => s.split("\n", 1)[0] === heading)?.split("\n").slice(1).join("\n").trim();
if (notesFor("Unreleased") !== "" || !notesFor(version)) {
  throw new Error("Move the Unreleased entries to a nonempty versioned changelog section before tagging.");
}
console.log(notesFor(version));
