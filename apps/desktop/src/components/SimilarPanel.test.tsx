import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { api, type SampleRow } from "../lib/api";
import SimilarPanel from "./SimilarPanel";

const row = (sampleId: number, name: string) =>
  ({ sampleId, rootId: 1, relPath: name, name, state: "analyzed", category: null, duration: 1 }) as SampleRow;

describe("SimilarPanel", () => {
  beforeEach(() => {
    vi.spyOn(api, "sampleDetail").mockResolvedValue({ hasVector: true, state: "analyzed" } as never);
    vi.spyOn(api, "similar").mockResolvedValue({
      neighbors: [{ row: row(2, "near.wav"), distance: 0.1 }],
      excludedWithoutVector: 0,
    } as never);
  });

  it("previews on a click and drags only once the pointer moves", async () => {
    const onPreview = vi.fn();
    const onDrag = vi.fn(() => Promise.resolve());
    render(
      <SimilarPanel
        reference={row(1, "ref.wav")}
        scope={{ root: null, folder: null }}
        roots={new Map([[1, { id: 1, path: "/s", state: "available" } as never]])}
        refreshTick={0}
        currentId={1}
        onPreview={onPreview}
        onUseAsReference={() => {}}
        onDrag={onDrag}
        onAnalyzeNow={() => {}}
      />,
    );
    const near = await waitFor(() => screen.getByText("near.wav"));

    fireEvent.pointerDown(near, { button: 0, buttons: 1, clientX: 10, clientY: 10 });
    fireEvent.pointerUp(window);
    fireEvent.pointerMove(window, { buttons: 0, clientX: 90, clientY: 10 });
    expect(onPreview).toHaveBeenCalledTimes(1);
    expect(onDrag).not.toHaveBeenCalled();

    fireEvent.pointerDown(near, { button: 0, buttons: 1, clientX: 10, clientY: 10 });
    fireEvent.pointerMove(window, { buttons: 1, clientX: 30, clientY: 10 });
    expect(onDrag).toHaveBeenCalledExactlyOnceWith(["/s/near.wav"], expect.any(Number));
  });

  const panel = (reference: SampleRow, folder: string | null) => (
    <SimilarPanel
      reference={reference}
      scope={{ root: folder === null ? null : 1, folder }}
      roots={new Map([[1, { id: 1, path: "/s", state: "available" } as never]])}
      refreshTick={0}
      currentId={1}
      onPreview={() => {}}
      onUseAsReference={() => {}}
      onDrag={() => Promise.resolve()}
      onAnalyzeNow={() => {}}
    />
  );
  const asked = () => vi.mocked(api.similar).mock.lastCall?.[1];

  it("searches the reference's own folder when none is picked in the tree", async () => {
    const reference = { ...row(1, "ref.wav"), relPath: "Pack/Kicks/ref.wav" };
    const { rerender } = render(panel(reference, null));
    await waitFor(() => expect(asked()).toEqual({ root: null, folder: null }));
    fireEvent.click(screen.getByText("This folder"));
    await waitFor(() => expect(asked()).toEqual({ root: 1, folder: "Pack/Kicks" }));
    rerender(panel(reference, "Pack"));
    await waitFor(() => expect(asked()).toEqual({ root: 1, folder: "Pack" }));
    fireEvent.click(screen.getByText("Whole library"));
    await waitFor(() => expect(asked()).toEqual({ root: null, folder: null }));
  });

  it("says which folder a sound is in", async () => {
    const far = { ...row(3, "far.wav"), relPath: "Packs/Other Pack/Snares/far.wav" };
    vi.mocked(api.similar).mockResolvedValue({ neighbors: [{ row: far, distance: 0.2 }], excludedWithoutVector: 0 } as never);
    render(panel(row(1, "ref.wav"), null));
    expect(await screen.findByText("Other Pack / Snares")).toBeTruthy();
  });
});
