// The gear in the top bar: theme, columns, retraining and the update check, and
// a note beside it when a newer version is out.

import { useState, type ReactNode } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { releasePage } from "../lib/updates";
import { useAppVersion } from "../lib/useAppVersion";
import { usePopover } from "../lib/usePopover";
import { useUpdateCheck } from "../lib/useUpdateCheck";
import Icon from "./Icon";

export interface SettingsMenuProps {
  /** Only a packaged app checks by itself, not `tauri dev`. */
  packaged?: boolean;
  /** The other settings. */
  children?: ReactNode;
}

export default function SettingsMenu({ packaged = import.meta.env.PROD, children }: SettingsMenuProps) {
  const current = useAppVersion();
  const [open, setOpen] = useState(false);
  const [unopened, setUnopened] = useState<string | null>(null);
  const { auto, setAuto, newer, noted, dismiss, manual, checkNow, clearManual } = useUpdateCheck(current, packaged);
  const { menu, button, popover } = usePopover(open, setOpen);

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
    <div className="menu settings-menu" ref={menu}>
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
        className="top-button"
        ref={button}
        aria-label="Settings"
        title="Settings"
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => (open ? setOpen(false) : show())}
      >
        <Icon name="settings" size={18} />
      </button>
      {open && (
        <div className="popover settings-panel" role="dialog" aria-label="Settings" tabIndex={-1} ref={popover}>
          {children}
          {current && (
            <section>
              <h3>Updates</h3>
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
            </section>
          )}
        </div>
      )}
    </div>
  );
}
