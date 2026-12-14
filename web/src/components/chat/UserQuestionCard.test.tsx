import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { api } from "../../api/client";
import { cachedChatMessage, setupAppTest } from "../../appTestFixtures";
import { UserQuestionCard } from "./UserQuestionCard";

setupAppTest();

const field = {
  key: "color", label: "Color", kind: "text", choices: [{ value: "__mh_custom__", label: "Red" }],
  required: true, allow_custom: true, min_length: 3,
};
const message = { ...cachedChatMessage, metadata: { fields: [field] } };

function choose(name: string) {
  fireEvent.click(screen.getByRole("combobox"));
  fireEvent.click(screen.getByRole("option", { name }));
}

it("persists a custom text answer separately from a colliding option, validates it and sends only the text", async () => {
  const answer = vi.spyOn(api, "answerQuestion").mockResolvedValue({ message });
  const view = render(<UserQuestionCard message={message} />);
  choose("Other…");
  const input = () => screen.getByPlaceholderText("Type your own answer…") as HTMLInputElement;
  expect(document.activeElement).toBe(input());
  for (const value of ["   ", "ab"]) {
    fireEvent.change(input(), { target: { value } });
    fireEvent.click(screen.getByText("Send answer"));
    expect(screen.getByRole("alert")).toBeTruthy();
    expect(answer).not.toHaveBeenCalled();
  }
  fireEvent.change(input(), { target: { value: "Sky blue" } });
  choose("Red");
  expect(screen.queryByRole("textbox")).toBeNull();
  choose("Other…");
  view.unmount();
  render(<UserQuestionCard message={message} />);
  expect(input().value).toBe("Sky blue");
  fireEvent.click(screen.getByText("Send answer"));
  await waitFor(() => expect(answer).toHaveBeenCalledWith(message.session_id, message.id,
    { action: "accept", content: { color: "Sky blue" } }));
});

it("keeps strict choices closed to custom answers", () => {
  render(<UserQuestionCard message={{ ...message, metadata: { fields: [{ ...field, allow_custom: false }] } }} />);
  fireEvent.click(screen.getByRole("combobox"));
  expect(screen.queryByRole("option", { name: "Other…" })).toBeNull();
});
