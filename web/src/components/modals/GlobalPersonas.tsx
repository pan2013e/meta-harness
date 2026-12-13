import { technicalInput } from "../common/textInput";
import { AdvancedSettings } from "../common/AdvancedSettings";
import { IconButton } from "../common/IconButton";
import { Button } from "../common/Button";
import { EmptyState } from "../common/EmptyState";
import { confirm } from "../common/confirm";
import { useShallow } from "zustand/react/shallow";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import { useId, useState } from "react";
import { Pencil, Plus, Trash2, UserRound } from "lucide-react";
import { api } from "../../api/client";
import { chatAdapterAvailable, useAppStore } from "../../store/useAppStore";
import type { GlobalPersona } from "../../types/api";
import { modelDisplayName } from "../common/ModelLabel";
import { PersonaModelFields } from "./PersonaModelFields";
import { AccessScopeBadges, AccessScopeFields, normalizeAccessScope } from "../common/AccessScopeFields";
import { Select } from "../common/FormControls";
import { HelpBubble } from "../common/HelpBubble";

export function GlobalPersonas() {
  const {
    adapters, adapterCatalogs, probes, globalPersonas, saveGlobalPersona, deleteGlobalPersona,
    activeSession, members, selectSession, remoteAccess,
  } = useAppStore(useShallow((state) => ({
    adapters: state.adapters,
    adapterCatalogs: state.adapterCatalogs,
    probes: state.probes,
    globalPersonas: state.globalPersonas,
    saveGlobalPersona: state.saveGlobalPersona,
    deleteGlobalPersona: state.deleteGlobalPersona,
    activeSession: state.activeSession,
    members: state.members,
    selectSession: state.selectSession,
    remoteAccess: state.remoteAccess,
  })));
  const [editor, setEditor] = useState<{ persona: GlobalPersona; creating: boolean } | null>(null);
  const [saving, setSaving] = useState(false);
  const headingId = useId();
  const harnessId = useId();
  const adapterIds = Object.keys(adapters);

  const run = async (action: () => Promise<void>) => {
    setSaving(true);
    try {
      await action();
    } catch (error) {
      reportInAppError(error);
    } finally {
      setSaving(false);
    }
  };

  const addToSession = (persona: GlobalPersona) => {
    const id = activeSession?.id;
    if (!id) return;
    void run(async () => {
      await api.addGlobalPersonaToSession(id, persona.handle);
      if (useAppStore.getState().activeSession?.id === id) await selectSession(id);
    });
  };

  const startCreating = () => setEditor({
    creating: true,
    persona: {
      handle: "",
      adapter_id: probes.find((probe) => probe.installed)?.adapter_id ?? adapterIds[0],
      display_name: "",
      persona_prompt: "",
      active_model: null,
      active_effort: null,
    },
  });

  const updateEditor = (values: Partial<GlobalPersona>) => {
    setEditor((current) => current && { ...current, persona: { ...current.persona, ...values } });
  };

  const save = async () => {
    if (!editor) return;
    const handle = editor.persona.handle.trim().replace(/^@+/, "").toLowerCase();
    if (editor.creating && globalPersonas.some((persona) => persona.handle === handle)) {
      notifyInApp("That persona already exists. Edit it from the list.", "error");
      return;
    }
    await run(async () => {
      await saveGlobalPersona({ ...editor.persona, ...normalizeAccessScope(editor.persona), handle });
      setEditor(null);
    });
  };

  return (
    <section aria-labelledby={headingId} className="space-y-4 text-sm">
      <header className="flex items-center justify-between gap-2 border-b border-line pb-3 sm:gap-3">
        <div className="min-w-0 space-y-1">
          <div className="flex items-center gap-1"><h2 id={headingId} className="hidden text-base font-semibold leading-tight text-ink sm:block">
            Personas
          </h2>
          <HelpBubble topic="Global personas">
            New sessions include personas whose harnesses are available. You can also add a global persona to the current session.
          </HelpBubble></div>
        </div>
        {globalPersonas.length > 0 && <Button icon={Plus}
          disabled={saving || !adapterIds.length} onClick={startCreating}>New persona</Button>}
      </header>
      {editor && (
        <form className="settings-card space-y-3"
          onSubmit={(event) => { event.preventDefault(); void save(); }}>
          <div className="grid gap-2.5 sm:grid-cols-3">
            <label className="block space-y-1">
              <span className="block text-xs font-medium text-ink-soft">Handle</span>
              <input {...technicalInput} className="mh-input font-mono" placeholder="@reviewer" required maxLength={49}
                value={editor.persona.handle} disabled={!editor.creating || saving}
                onChange={(event) => updateEditor({ handle: event.target.value })} />
            </label>
            <div className="space-y-1">
              <label htmlFor={harnessId} className="block text-xs font-medium text-ink-soft">Harness</label>
              <Select
                id={harnessId}
                value={editor.persona.adapter_id}
                disabled={saving}
                options={[
                  ...(!adapters[editor.persona.adapter_id] ? [{ value: editor.persona.adapter_id, label: editor.persona.adapter_id }] : []),
                  ...adapterIds.map((id) => ({ value: id, label: adapters[id].display_name })),
                ]}
                onChange={(next) => updateEditor({
                  adapter_id: next, active_model: null, active_effort: null,
                })}
              />
            </div>
            <label className="block space-y-1">
              <span className="block text-xs font-medium text-ink-soft">Display name</span>
              <input className="mh-input" value={editor.persona.display_name} maxLength={128}
                disabled={saving} onChange={(event) => updateEditor({ display_name: event.target.value })} />
            </label>
          </div>
          <PersonaModelFields label="Global persona" catalog={adapterCatalogs[editor.persona.adapter_id]}
            model={editor.persona.active_model} effort={editor.persona.active_effort}
            onChange={updateEditor} disabled={saving} />
          <AdvancedSettings changed={Number(!!editor.persona.persona_prompt) + Number(!!editor.persona.read_only || !!editor.persona.read_only_paths?.length || !!editor.persona.writable_paths?.length)}
            reset={() => updateEditor({ persona_prompt: "", read_only: false, read_only_paths: [], writable_paths: [] })}>
          <label className="block space-y-1">
            <span className="block text-xs font-medium text-ink-soft">Instructions</span>
            <textarea className="mh-textarea" rows={3} value={editor.persona.persona_prompt} maxLength={16000}
              disabled={saving} onChange={(event) => updateEditor({ persona_prompt: event.target.value })} />
          </label>
          <AccessScopeFields value={editor.persona} onChange={updateEditor} disabled={saving} />
          </AdvancedSettings>
          <div className="flex justify-end gap-2 pt-1">
            <Button onClick={() => setEditor(null)} disabled={saving}>Cancel</Button>
            <Button type="submit" variant="primary"
              disabled={saving || !editor.persona.handle.trim()}>Save persona</Button>
          </div>
        </form>
      )}
      {globalPersonas.map((persona) => {
        const ready = probes.some((probe) => probe.adapter_id === persona.adapter_id && chatAdapterAvailable(probe, remoteAccess));
        const inSession = members.some((member) => member.handle.toLowerCase() === persona.handle);
        return (
          <article key={persona.handle} className="min-w-0 space-y-3 rounded-card border border-line bg-panel p-3 sm:p-4">
            <div className="space-y-1">
              <div className="min-w-0">
                <h3 className="text-sm font-medium text-ink [overflow-wrap:anywhere]">{persona.display_name}</h3>
                <p className="text-xs text-ink-muted [overflow-wrap:anywhere]">@{persona.handle} · {adapters[persona.adapter_id]?.display_name ?? persona.adapter_id}</p>
              </div>
            </div>
            <div className="flex flex-wrap items-center gap-2">
                {activeSession && !activeSession.archived_at && (
                  <Button size="sm" disabled={saving || inSession || !ready}
                    onClick={() => addToSession(persona)}>
                    {inSession ? "In session" : ready ? "Add to session" : "Harness unavailable"}
                  </Button>
                )}
                <IconButton icon={Pencil} size="sm" label={"Edit global persona @" + persona.handle} disabled={saving}
                  className="pointer-coarse:min-h-11 pointer-coarse:min-w-11"
                  onClick={() => setEditor({ persona, creating: false })} />
                <IconButton icon={Trash2} size="sm" label={"Delete global persona @" + persona.handle} disabled={saving}
                  className="pointer-coarse:min-h-11 pointer-coarse:min-w-11"
                  onClick={() => void run(async () => {
                    if (!await confirm({
                      title: `Delete global persona @${persona.handle}?`,
                      body: "Remove this template from Global Personas.",
                      confirmLabel: "Delete persona",
                      tone: "danger",
                    })) return;
                    await deleteGlobalPersona(persona.handle);
                    if (editor?.persona.handle === persona.handle) setEditor(null);
                  })} />
            </div>
            {(persona.active_model || persona.active_effort) && (
              <p className="text-xs text-ink-soft [overflow-wrap:anywhere]">{[persona.active_model && modelDisplayName(persona.active_model, adapterCatalogs[persona.adapter_id]), persona.active_effort].filter(Boolean).join(" · ")}</p>
            )}
            {persona.persona_prompt && <p className="line-clamp-2 select-text text-xs text-ink-muted [overflow-wrap:anywhere]">{persona.persona_prompt}</p>}
            <AccessScopeBadges value={persona} />
          </article>
        );
      })}
      {!globalPersonas.length && !editor && <EmptyState icon={UserRound} title="No personas yet" hint="Create a persona to reuse its settings across chats."
        action={<Button variant="primary" icon={Plus} disabled={saving || !adapterIds.length} onClick={startCreating}>New persona</Button>} />}
    </section>
  );
}
