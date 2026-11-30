import { api } from "./api/client";

export const SESSION_ID = /^s_[0-9a-f]{10}$/;

const pending = new Map<string, ReturnType<typeof api.sessionReference>>();

export function sessionReference(id: string) {
  const existing = pending.get(id);
  if (existing) return existing;
  const request = api.sessionReference(id).finally(() => pending.delete(id));
  pending.set(id, request);
  return request;
}
