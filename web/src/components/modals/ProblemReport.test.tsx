import { expect, test } from "vitest";
import { problemReportUrl } from "./ProblemReport";

test("prefills only allowlisted build fields and built-in CLI versions", () => {
  const { href } = problemReportUrl({
    version: "1.8.0", commit: "abcd12", deployment: "desktop",
    os: "windows", arch: "x86_64", release_build: true,
  }, "1.7.2", ["1.2.3", "C:/Users/private", "2.1.0", "3.3.3"]);
  const actual = new URL(href);
  expect(actual.origin + actual.pathname).toBe("https://github.com/pan2013e/meta-harness/issues/new");
  expect(Object.fromEntries(actual.searchParams)).toEqual({
    template: "bug_report.yml", version: "1.8.0", build: "abcd12",
    deployment: "Desktop", platform: "windows x86_64", harnesses: "Codex 1.2.3, Antigravity 2.1.0",
  });
});
