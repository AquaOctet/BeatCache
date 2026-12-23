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
});
