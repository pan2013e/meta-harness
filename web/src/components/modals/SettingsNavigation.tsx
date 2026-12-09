import type { Ref } from "react";
import {
  Bell, CalendarClock, FlaskConical, Github, Globe, HardDrive, Info, KeyRound, Package, Palette,
  Sliders, Sparkles, Terminal, UserPlus, type LucideIcon,
} from "lucide-react";
import { ChevronRight } from "lucide-react";
import { Button } from "../common/Button";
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

export function SettingsNavigation({ navRef, remote, section, mobileDetail, onSelect }: {
  navRef: Ref<HTMLElement>;
  remote: boolean;
  section: SettingsSection;
  mobileDetail: boolean;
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
      className={`${mobileDetail ? "hidden sm:flex" : "flex"} w-full flex-col gap-2 overflow-y-auto
        border-line bg-inset/45 p-3 sm:w-52 sm:shrink-0 sm:gap-1 sm:border-r sm:p-2`}
    >
      {visibleGroups.map((group, groupIndex) => (
        <div key={group.label} className={`shrink-0 ${groupIndex > 0 ? "mt-2" : ""}`}>
          <div className="settings-group-label">{group.label}</div>
          <div className="flex flex-col gap-1">
            {group.items.map(([id, label, Icon]) => {
              const active = section === id;
              return (
                <Button
                  key={id}
                  variant="ghost"
                  aria-pressed={active}
                  onClick={() => onSelect(id)}
                  className={`relative min-h-11 justify-start gap-2 px-2 text-left pointer-coarse:min-h-11 sm:min-h-8 ${
                    active
                      ? "bg-brand-soft/80 text-brand-ink sm:before:absolute sm:before:left-0 sm:before:top-1.5 sm:before:bottom-1.5 sm:before:w-[2px] sm:before:rounded-full sm:before:bg-brand"
                      : "text-ink-soft hover:bg-hover hover:text-ink"
                  }`}
                >
                  <Icon size={16} strokeWidth={1.75} className="shrink-0" aria-hidden="true" />
                  <span className="flex-1">{label}</span>
                  <ChevronRight size={16} strokeWidth={1.75} className="text-ink-muted sm:hidden" aria-hidden="true" />
                </Button>
              );
            })}
          </div>
        </div>
      ))}
    </nav>
  );
}
