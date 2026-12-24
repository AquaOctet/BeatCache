import { useEffect, useState } from "react";
import { api } from "./api";
import { isVersion } from "./updates";

/** The version of this app as `v1.2.3`, once it is known. */
export function useAppVersion(): string | null {
  const [current, setCurrent] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    api
      .appVersion()
      .then((v) => live && isVersion(`v${v}`) && setCurrent(`v${v}`))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, []);
  return current;
}
