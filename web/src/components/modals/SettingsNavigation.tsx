import type { Ref } from "react";
import {
  Bell, CalendarClock, FlaskConical, Github, Globe, HardDrive, Info, KeyRound, Package, Palette,
  Sliders, Sparkles, Terminal, UserPlus, type LucideIcon,
} from "lucide-react";
import type { SettingsSection } from "../../store/useAppStore";

type SectionItem = readonly [SettingsSection, string, LucideIcon];

const sectionGroups: ReadonlyArray<{ label: string; items: readonly SectionItem[] }> = [
  {
    label: "Workspace",
    items: [
      ["session", "Session", Sliders],
      ["jobs", "Jobs", CalendarClock],
      ["harnesses", "Harnesses & Models", Terminal],
      ["personas", "Global Personas", UserPlus],
      ["skills", "Skills", Sparkles],
    ],
  },
  {
    label: "Integrations",
    items: [
      ["github", "GitHub", Github],
      ["network", "Network", Globe],
      ["authentication", "Authentication", KeyRound],
      ["packages", "Packages", Package],
    ],
  },
  {
    label: "Application",
    items: [
      ["appearance", "Appearance", Palette],
      ["notifications", "Notifications", Bell],
      ["storage", "Storage & Data", HardDrive],
      ["experimental", "Experimental", FlaskConical],
      ["about", "About", Info],
    ],
  },
];

const allSections: readonly SectionItem[] = sectionGroups.flatMap((group) => group.items);

export function settingsSectionLabel(section: SettingsSection) {
  return allSections.find(([id]) => id === section)?.[1];
}

export function SettingsNavigation({ navRef, remote, section, onSelect }: {
  navRef: Ref<HTMLElement>;
  remote: boolean;
  section: SettingsSection;
  onSelect: (section: SettingsSection) => void;
}) {
  const visibleGroups = sectionGroups.map((group) => ({
    ...group,
    items: group.items.filter(([id]) => remote || (id !== "authentication" && id !== "packages")),
  }));
  return (
    <nav
      ref={navRef}
      aria-label="Settings sections"
      className="w-full sm:w-52 shrink-0 border-b sm:border-b-0 sm:border-r border-line bg-inset/45 p-2.5 flex sm:flex-col gap-1 overflow-x-auto sm:overflow-y-auto"
    >
      {visibleGroups.map((group, groupIndex) => (
        <div key={group.label} className={`flex shrink-0 gap-1 sm:block ${groupIndex > 0 ? "sm:mt-2" : ""}`}>
          <div className="hidden sm:block settings-group-label">{group.label}</div>
          <div className="flex sm:flex-col gap-0.5">
            {group.items.map(([id, label, Icon]) => {
              const active = section === id;
              return (
                <button
                  key={id}
                  type="button"
                  aria-pressed={active}
                  onClick={() => onSelect(id)}
                  className={`relative inline-flex items-center gap-2 rounded-md px-2.5 py-1.5 text-xs font-medium shrink-0 text-left transition-colors ${
                    active
                      ? "bg-brand-soft/80 text-brand-ink sm:before:absolute sm:before:left-0 sm:before:top-1.5 sm:before:bottom-1.5 sm:before:w-[2px] sm:before:rounded-full sm:before:bg-brand"
                      : "text-ink-soft hover:bg-hover hover:text-ink"
                  }`}
                >
                  <Icon size={14} className="shrink-0" />
                  <span>{label}</span>
                </button>
              );
            })}
          </div>
        </div>
      ))}
    </nav>
  );
}
