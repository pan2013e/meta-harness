import { Tooltip } from "../common/Tooltip";
import { saveGeneratedFile } from "../common/FileDownload";
import { HelpBubble } from "../common/HelpBubble";
import { Button } from "../common/Button";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import { useRef, useState } from "react";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";

export function SettingsBackup() {
  const theme = useAppStore((state) => state.theme);
  const importSettings = useAppStore((state) => state.importSettings);
  const [file, setFile] = useState<File | null>(null);
  const [working, setWorking] = useState<"export" | "import" | null>(null);
  const fileInput = useRef<HTMLInputElement>(null);

  const run = async (kind: NonNullable<typeof working>, action: () => Promise<void>) => {
    setWorking(kind);
    try {
      await action();
    } catch (error) {
      reportInAppError(error);
    } finally {
      setWorking(null);
    }
  };

  const download = () => run("export", () => saveGeneratedFile("meta-harness-settings.json", async () => {
    const settings = { ...(await api.exportSettings()), theme };
    return new Blob([JSON.stringify(settings, null, 2) + "\n"], { type: "application/json" });
  }));

  const upload = () => run("import", async () => {
    if (!file) return;
    if (file.size > 2 * 1024 * 1024) throw new Error("Choose a settings JSON file under 2 MiB.");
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
        <h3 className="settings-heading">Settings backup</h3>
        <HelpBubble topic="Settings backup">
          <p>Backups include your theme, notifications, model and quota defaults, global personas, and harness config files edited for active profiles.</p>
          <p>Imports merge preferences by harness or persona handle and replace matching config files.</p>
          <p>Session settings stay with each session. Skills, profile selection, authentication, and proxy settings stay with the installation.</p>
        </HelpBubble>
      </div>
      <p className="text-ink-muted">Keep backups private. Harness config files can contain secrets.</p>
      <div className="flex flex-wrap items-center gap-2">
        <Button size="sm" loading={working === "export"} disabled={working !== null} onClick={() => void download()}>
          {working === "export" ? "Exporting…" : "Export settings"}
        </Button>
        <Button size="sm" disabled={working !== null} onClick={() => fileInput.current?.click()}>Choose JSON file</Button>
        <input ref={fileInput} aria-label="Settings JSON file" type="file" accept=".json,application/json" hidden
          onChange={(event) => {
            setFile(event.currentTarget.files?.[0] ?? null);
            event.currentTarget.value = "";
          }} />
        {file && (
          <>
            <Tooltip asChild text={file.name}><span className="max-w-56 truncate text-ink-muted" >{file.name}</span></Tooltip>
            <Button variant="primary" size="sm" loading={working === "import"} disabled={working !== null} onClick={() => void upload()}>
              {working === "import" ? "Importing…" : "Import settings"}
            </Button>
          </>
        )}
      </div>
      {file && <p className="text-warn">Importing can replace matching harness config files.</p>}
    </section>
  );
}
