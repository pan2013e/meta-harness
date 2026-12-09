import { Tooltip } from "../common/Tooltip";
import { saveGeneratedFile } from "../common/FileDownload";
import { HelpBubble } from "../common/HelpBubble";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import { useState } from "react";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";

const buttonClass = "settings-button";

export function SettingsBackup() {
  const theme = useAppStore((state) => state.theme);
  const importSettings = useAppStore((state) => state.importSettings);
  const [file, setFile] = useState<File | null>(null);
  const [working, setWorking] = useState(false);

  const run = async (action: () => Promise<void>) => {
    setWorking(true);
    try {
      await action();
    } catch (error) {
      reportInAppError(error);
    } finally {
      setWorking(false);
    }
  };

  const download = () => run(() => saveGeneratedFile("meta-harness-settings.json", async () => {
    const settings = { ...(await api.exportSettings()), theme };
    return new Blob([JSON.stringify(settings, null, 2) + "\n"], { type: "application/json" });
  }));

  const upload = () => run(async () => {
    if (!file) return;
    if (file.size > 2 * 1024 * 1024) throw new Error("Choose a settings JSON file under 2 MB.");
    let document: unknown;
    try {
      document = JSON.parse(await file.text());
    } catch {
      throw new Error("This file is not valid JSON.");
    }
    await importSettings(document);
    setFile(null);
    notifyInApp("Settings imported.", "success");
  });

  return (
    <section className="settings-card space-y-3">
      <div className="flex items-center gap-1">
        <h2 className="settings-heading">Settings backup</h2>
        <HelpBubble topic="Settings backup">
          <p>Backups include your theme, notifications, model and quota defaults, global personas, and harness config files edited for active profiles.</p>
          <p>Imports merge preferences by harness or persona handle and replace matching config files.</p>
          <p>Session settings stay with each session. Skills, profile selection, authentication, and proxy settings stay with the installation.</p>
        </HelpBubble>
      </div>
      <p className="text-ink-muted">Keep backups private. Harness config files can contain secrets.</p>
      <div className="flex flex-wrap items-center gap-2">
        <button type="button" className={buttonClass} disabled={working} onClick={() => void download()}>
          Export settings
        </button>
        <label className={buttonClass + " relative cursor-pointer focus-within:outline-2 focus-within:outline-brand-ink"}>
          Choose JSON file
          <input aria-label="Settings JSON file" type="file" accept=".json,application/json" disabled={working}
            className="sr-only" onChange={(event) => {
              setFile(event.target.files?.[0] ?? null);
              event.currentTarget.value = "";
            }} />
        </label>
        {file && (
          <>
            <Tooltip asChild text={file.name}><span className="max-w-56 truncate text-ink-muted" >{file.name}</span></Tooltip>
            <button type="button" className={buttonClass} disabled={working} onClick={() => void upload()}>
              Import settings
            </button>
          </>
        )}
      </div>
      {file && <p className="text-warn">Importing can replace matching harness config files.</p>}
    </section>
  );
}
