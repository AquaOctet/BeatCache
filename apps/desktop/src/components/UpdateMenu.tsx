// The version in the bottom bar, with the settings for the update check behind
// it, and a note beside it when a newer version is out.

import { useEffect, useRef, useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api } from "../lib/api";
import { isVersion, releasePage } from "../lib/updates";
import { useUpdateCheck } from "../lib/useUpdateCheck";

export interface UpdateMenuProps {
  /** Only a packaged app checks by itself, not `tauri dev`. */
  packaged?: boolean;
}

export default function UpdateMenu({ packaged = import.meta.env.PROD }: UpdateMenuProps) {
  const [current, setCurrent] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const [unopened, setUnopened] = useState<string | null>(null);
  const { auto, setAuto, newer, noted, dismiss, manual, checkNow, clearManual } = useUpdateCheck(current, packaged);
  const menu = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const popover = useRef<HTMLDivElement>(null);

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

  useEffect(() => {
    if (!open) return;
    popover.current?.focus();
    const close = () => setOpen(false);
    const outside = (e: Event) => {
      if (!menu.current?.contains(e.target as Node)) close();
    };
    const escape = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      close();
      button.current?.focus();
    };
    document.addEventListener("pointerdown", outside);
    document.addEventListener("focusin", outside);
    document.addEventListener("keydown", escape);
    return () => {
      document.removeEventListener("pointerdown", outside);
      document.removeEventListener("focusin", outside);
      document.removeEventListener("keydown", escape);
    };
  }, [open]);

  if (current === null) return null;

  const show = () => {
    clearManual();
    setUnopened(null);
    setOpen(true);
  };
  const download = (version: string) => {
    const page = releasePage(version);
    openUrl(page).catch(() => {
      show();
      setUnopened(page);
    });
  };
  const checking = manual === "checking";

  return (
    <div className="update-menu" ref={menu}>
      {/* Always there, so that a new version is announced. The popover says it
          too, so this stays quiet while that is open. */}
      <span role="status" aria-live={open ? "off" : "polite"}>
        {noted && `${noted} is available`}
      </span>
      {noted && (
        <>
          <button type="button" className="mini" aria-label={`Download ${noted}`} onClick={() => download(noted)}>
            Download
          </button>
          <button
            type="button"
            className="mini"
            aria-label={`Dismiss ${noted}`}
            onClick={() => {
              dismiss();
              button.current?.focus();
            }}
          >
            ✕
          </button>
        </>
      )}
      <button
        type="button"
        className="mini"
        ref={button}
        aria-label={`Version ${current}, updates`}
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => (open ? setOpen(false) : show())}
      >
        {current}
      </button>
      {open && (
        <div className="update-popover" role="dialog" aria-label="Updates" tabIndex={-1} ref={popover}>
          <label>
            <input type="checkbox" checked={auto} onChange={(e) => setAuto(e.target.checked)} />
            Check for updates automatically
          </label>
          <div className="update-result">
            <button type="button" aria-disabled={checking} onClick={() => !checking && checkNow()}>
              Check now
            </button>
            <span role="status">
              {checking
                ? "Checking…"
                : typeof manual === "object"
                  ? manual.failed
                  : newer
                    ? `${newer} is available`
                    : manual === "done" && "You have the newest version."}
            </span>
            {newer && !checking && (
              <button type="button" onClick={() => download(newer)}>
                Download
              </button>
            )}
          </div>
          {unopened && (
            <p role="alert">
              Could not open the browser. The address is <span className="update-address">{unopened}</span>
            </p>
          )}
          <p className="muted">Asks GitLab for the newest version. Nothing about you or your samples is sent.</p>
        </div>
      )}
    </div>
  );
}
