import { describe, expect, it, vi } from "vitest";
import { act, render, screen, fireEvent, waitFor } from "@testing-library/react";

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

describe("App list loading", () => {
  it("loads a large scope page by page instead of fetching every row", async () => {
    stubBackend();
    const base = invoke.getMockImplementation() as (cmd: string, args?: Record<string, unknown>) => unknown;
    invoke.mockImplementation((cmd: string, args?: Record<string, unknown>) => {
      if (cmd !== "search") return base(cmd, args);
      const offset = (args?.offset as number) ?? 0;
      const limit = (args?.limit as number) ?? 0;
      const rows = Array.from({ length: Math.min(limit, 50_000 - offset) }, (_, i) => ({
        sampleId: offset + i + 1,
        rootId: 1,
        relPath: `Drums/s-${offset + i}.wav`,
        name: `s-${offset + i}.wav`,
        state: "analyzed",
        category: "kick",
        duration: 1,
        bpm: null,
        key: null,
        loudnessLufs: null,
        brightness: null,
        isLoop: false,
        tempo: null,
      }));
      return Promise.resolve({ rows, total: 50_000 });
    });
    invoke.mockClear();
    render(<App />);
    await screen.findByText(/50,000 samples/);
    // Give the scroll-settle timer time to request the neighbouring page.
    await new Promise((r) => setTimeout(r, 250));
    const offsets = searchCalls().map((c) => c[1]?.offset as number);
    expect(offsets).toContain(0);
    expect(Math.max(...offsets)).toBeLessThan(1000);
    expect(searchCalls().length).toBeLessThan(6);
  });
});

describe("App category refresh", () => {
  it("reloads the list when predictions were recomputed, and only then", async () => {
    stubBackend();
    invoke.mockClear();
    render(<App />);
    await screen.findByText("Drums");
    const call = (invoke.mock.calls as Call[]).find((c) => c[0] === "subscribe_progress") as Call;
    const channel = call[1]?.channel as { onmessage: (ev: unknown) => void };
    const progress = (predictions: number) =>
      act(() => channel.onmessage({ kind: "progress", roots: [], predictions }));

    progress(0);
    await new Promise((r) => setTimeout(r, 1500));
    const settled = searchCalls().length;
    progress(0);
    await new Promise((r) => setTimeout(r, 1500));
    expect(searchCalls().length).toBe(settled);

    progress(1);
    await waitFor(() => expect(searchCalls().length).toBeGreaterThan(settled), { timeout: 3000 });
  });
});
