// @vitest-environment happy-dom
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";
import { activityTimeline, InboxComments } from "./InboxComments";

vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn() }));

const comment = (id: string, createdAt: string) => ({
  id,
  kind: "comment",
  author: "maya",
  body: id,
  createdAt,
  url: "",
  state: "",
  path: "",
  line: null,
  resolved: false,
  replies: [],
});
const commit = (oid: string, author: string, committedDate: string) => ({
  oid,
  messageHeadline: oid,
  author,
  committedDate,
  url: "",
});

describe("activityTimeline", () => {
  it("interleaves comments and commits oldest first", () => {
    const entries = activityTimeline({
      truncated: false,
      comments: [
        comment("review", "2026-10-03T12:00:00Z"),
        comment("opened", "2026-10-03T09:00:00Z"),
      ],
      commits: [
        commit("c1", "maya", "2026-10-03T10:00:00Z"),
        commit("c2", "maya", "2026-10-03T10:05:00Z"),
        commit("c3", "jonas", "2026-10-03T10:10:00Z"),
        commit("c4", "maya", "2026-10-03T13:00:00Z"),
      ],
    });
    expect(
      entries.map((entry) =>
        entry.kind === "comment" ? entry.comment.id : entry.commit.oid,
      ),
    ).toEqual(["opened", "c1", "c2", "c3", "review", "c4"]);
  });
});

describe("InboxComments timeline", () => {
  it("puts a push and a bare approval on the rail between comments", () => {
    (
      globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }
    ).IS_REACT_ACT_ENVIRONMENT = true;
    const container = document.createElement("div");
    const root = createRoot(container);
    act(() =>
      root.render(
        createElement(InboxComments, {
          thread: {
            truncated: false,
            comments: [
              comment(
                "Can we handle concurrent retries?",
                "2026-10-03T09:00:00Z",
              ),
              {
                ...comment("", "2026-10-03T12:00:00Z"),
                id: "approval",
                kind: "review",
                author: "priya",
                state: "APPROVED",
              },
            ],
            commits: [
              commit("abc1234def", "maya", "2026-10-03T10:00:00Z"),
              commit("def5678abc", "maya", "2026-10-03T10:05:00Z"),
            ],
          },
          loading: false,
          error: null,
          cwd: "/repo",
          provider: "github",
        }),
      ),
    );
    const text = container.textContent ?? "";
    expect(text).toContain("Activity");
    expect(text).toContain("1 comment · 2 commits");
    expect(text.indexOf("concurrent retries")).toBeLessThan(
      text.indexOf("added 2 commits"),
    );
    expect(text.indexOf("abc1234")).toBeLessThan(text.indexOf("priya"));
    expect(text).toContain("priyaapproved");
    act(() => root.unmount());
  });
});

describe("InboxComments resolved threads", () => {
  it("collapses them to their header until opened, across refreshes", () => {
    (
      globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }
    ).IS_REACT_ACT_ENVIRONMENT = true;
    const container = document.createElement("div");
    const root = createRoot(container);
    const at = "2026-10-03T09:00:00Z";
    const text = () => container.textContent ?? "";
    const toggle = () =>
      container.querySelector<HTMLButtonElement>("button[aria-expanded]");
    const show = (resolved: boolean, timeline: boolean) =>
      act(() =>
        root.render(
          createElement(InboxComments, {
            // Every render gets new objects, as a refresh does.
            thread: {
              truncated: false,
              comments: [
                { ...comment("Open question", at), threadId: "open" },
                {
                  ...comment("Guard the retry", at),
                  path: "src/retry.ts",
                  line: 12,
                  threadId: "guard",
                  resolved,
                  replies: [comment("Done", at), comment("Thanks", at)],
                },
              ],
              commits: timeline ? [] : undefined,
            },
            loading: false,
            error: null,
            cwd: "/repo",
            provider: "github",
            replyMode: "thread",
            onReply: () => {},
          }),
        ),
      );
    const replyButtons = () => text().split("Reply").length - 1;

    for (const timeline of [true, false]) {
      show(false, timeline);
      expect(toggle()).toBeNull();
      expect(text()).toContain("Guard the retry");
      expect(text()).toContain("Thanks");
      const unresolvedReplies = replyButtons();

      show(true, timeline);
      expect(toggle()?.getAttribute("aria-expanded")).toBe("false");
      expect(text()).toContain("Open question");
      expect(text()).toContain("src/retry.ts:12");
      expect(text()).toContain("Resolved");
      expect(text()).toContain("2 replies");
      expect(text()).not.toContain("Guard the retry");
      expect(text()).not.toContain("Thanks");
      expect(replyButtons()).toBe(1);

      act(() => toggle()?.click());
      show(true, timeline);
      expect(toggle()?.getAttribute("aria-expanded")).toBe("true");
      expect(text()).toContain("Guard the retry");
      expect(text()).toContain("Thanks");
      expect(text()).not.toContain("2 replies");
      expect(replyButtons()).toBe(unresolvedReplies);

      show(false, timeline);
      show(true, timeline);
      expect(toggle()?.getAttribute("aria-expanded")).toBe("false");

      act(() => toggle()?.click());
      act(() => toggle()?.click());
      expect(text()).not.toContain("Guard the retry");
    }
    act(() => root.unmount());
  });
});
