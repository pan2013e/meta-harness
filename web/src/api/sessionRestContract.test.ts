import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { sessionRestContract } from "../types/sessionRestContract.fixture";
import { api } from "./client";

const fetchRequest = vi.fn<typeof globalThis.fetch>();

beforeEach(() => {
  fetchRequest.mockReset().mockImplementation(async () => new Response("{}"));
  vi.stubGlobal("fetch", fetchRequest);
});

afterEach(() => vi.unstubAllGlobals());

function expectRequest(path: string, method: string, payload: object) {
  expect(fetchRequest).toHaveBeenLastCalledWith(path, expect.objectContaining({
    method,
    body: JSON.stringify(payload),
  }));
  expect(fetchRequest.mock.lastCall?.[1]?.headers).toBeInstanceOf(Headers);
  expect(new Headers(fetchRequest.mock.lastCall?.[1]?.headers).get("Content-Type")).toBe("application/json");
}

it.each(sessionRestContract.create)("POST preserves the wire body when $name", async ({ request }) => {
  await api.createSession("fixture/project", request);
  expectRequest("/api/projects/fixture%2Fproject/sessions", "POST", request);

  await api.createStandaloneSession(request);
  expectRequest("/api/sessions", "POST", request);
});

it.each(sessionRestContract.patch)("PATCH preserves the wire body when $name", async ({ request }) => {
  await api.patchSession("fixture/session", request);
  expectRequest("/api/sessions/fixture%2Fsession", "PATCH", request);
});
