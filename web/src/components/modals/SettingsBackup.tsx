import { saveGeneratedFile } from "../common/FileDownload";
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
      <h2 className="settings-heading">Settings backup</h2>
      <p className="text-ink-muted">Transfer your theme, notification preferences, harness model defaults, quota preferences, and global personas. Import merges records by harness or persona handle.</p>
      <p className="text-ink-muted">Backups include harness config files edited in Meta-Harness for the active profiles. Keep the backup private. Config files can contain tokens or commands, and importing replaces the matching files.</p>
      <p className="text-ink-muted">Session settings live with each session. Installed skills, profile selection, authentication, and proxy settings belong to the installation.</p>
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
            <span className="max-w-56 truncate text-ink-muted" title={file.name}>{file.name}</span>
            <button type="button" className={buttonClass} disabled={working} onClick={() => void upload()}>
              Import settings
            </button>
          </>
        )}
      </div>
    </section>
  );
}
