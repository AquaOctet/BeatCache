import { describe, expect, it, vi } from "vitest";
import { render, screen, fireEvent, waitFor } from "@testing-library/react";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invoke(...args),
  Channel: class {
    onmessage: unknown = null;
  },
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn() }));

import App from "./App";

type Call = [string, Record<string, unknown> | undefined];
const searchCalls = () => (invoke.mock.calls as Call[]).filter((c) => c[0] === "search");

function stubBackend() {
  invoke.mockImplementation((cmd: string, args?: Record<string, unknown>) => {
    switch (cmd) {
      case "list_roots":
        return Promise.resolve([{ id: 1, path: "/tmp/lib", state: "available" }]);
      case "folder_tree":
        if (args?.prefix) return Promise.resolve([]);
        return Promise.resolve([
          { name: "Drums", path: "Drums", sampleCount: 3, waiting: 0, analyzed: 3, failed: 0, missing: 0 },
          { name: "Synths", path: "Synths", sampleCount: 2, waiting: 0, analyzed: 2, failed: 0, missing: 0 },
        ]);
      case "categories":
        return Promise.resolve([
          { id: "kick", name: "Kick" },
          { id: "snare", name: "Snare" },
        ]);
      case "search":
        return Promise.resolve({ rows: [], total: 0 });
      case "scope_summary":
        return Promise.resolve({ total: 0, analyzed: 0 });
      case "failed_samples":
        return Promise.resolve([]);
      default:
        return Promise.resolve(undefined);
    }
  });
}

describe("App filter persistence (AE3)", () => {
  it("keeps the active category filter when switching folders", async () => {
    stubBackend();
    render(<App />);
    await screen.findByText("Drums");

    fireEvent.click(screen.getByRole("button", { name: "Kick" }));
    await waitFor(() => {
      const last = searchCalls().at(-1) as Call;
      expect(last[1]).toMatchObject({ filter: { categories: ["kick"] } });
    });

    fireEvent.click(screen.getByText("Drums"));
    await waitFor(() => {
      const last = searchCalls().at(-1) as Call;
      expect(last[1]).toMatchObject({
        scope: { root: 1, folder: "Drums" },
        filter: { categories: ["kick"] },
      });
    });

    fireEvent.click(screen.getByText("Synths"));
    await waitFor(() => {
      const last = searchCalls().at(-1) as Call;
      expect(last[1]).toMatchObject({
        scope: { root: 1, folder: "Synths" },
        filter: { categories: ["kick"] },
      });
    });
    expect(screen.getByRole("button", { name: "Kick" })).toHaveAttribute("aria-pressed", "true");
  });
});
