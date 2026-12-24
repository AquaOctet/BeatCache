import { useCallback, useState } from "react";

/** A setting kept between starts, or only for this one without storage. */
export function useStored<T>(key: string, parse: (stored: string | null) => T) {
  const [value, setValue] = useState(() => {
    try {
      return parse(localStorage.getItem(key));
    } catch {
      return parse(null);
    }
  });
  const store = useCallback(
    (next: T) => {
      setValue(next);
      try {
        localStorage.setItem(key, String(next));
      } catch {
        // Not kept.
      }
    },
    [key],
  );
  return [value, store] as const;
}
