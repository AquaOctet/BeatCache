import "@testing-library/jest-dom/vitest";
import { afterEach } from "vitest";
import { cleanup } from "@testing-library/react";

// Vitest runs without `globals`, so Testing Library cannot register its own
// afterEach cleanup; unmount between tests explicitly.
afterEach(cleanup);

// TanStack Virtual observes the scroll element with ResizeObserver, which
// jsdom does not provide; sizes come from `initialRect` in tests instead.
if (typeof globalThis.ResizeObserver === "undefined") {
  class ResizeObserverStub {
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  globalThis.ResizeObserver = ResizeObserverStub as unknown as typeof ResizeObserver;
}
