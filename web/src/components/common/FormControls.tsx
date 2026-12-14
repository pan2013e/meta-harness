import { Check, ChevronDown, ChevronRight, Search, X } from "lucide-react";
import {
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactNode,
  type RefObject,
} from "react";
import { createPortal } from "react-dom";

export interface SelectOption {
  value: string;
  label: string;
  disabled?: boolean;
}

export interface SelectProps {
  id?: string;
  name?: string;
  value: string;
  options: readonly SelectOption[];
  onChange: (value: string) => void;
  disabled?: boolean;
  required?: boolean;
  placeholder?: string;
  ariaLabel?: string;
  ariaDescribedBy?: string;
  ariaLabelledBy?: string;
  className?: string;
  size?: "sm" | "md";
}

const POPOVER_MARGIN = 8;
const POPOVER_GAP = 4;

function positionListbox(trigger: HTMLElement, list: HTMLElement) {
  const viewport = window.visualViewport;
  const styles = getComputedStyle(list);
  const inset = (edge: string) => Number.parseFloat(styles.getPropertyValue(`--select-inset-${edge}`)) || 0;
  const viewportLeft = viewport?.offsetLeft ?? 0;
  const viewportTop = viewport?.offsetTop ?? 0;
  const left = viewportLeft + POPOVER_MARGIN + inset("left");
  const top = viewportTop + POPOVER_MARGIN + inset("top");
  const right = viewportLeft + (viewport?.width ?? window.innerWidth) - POPOVER_MARGIN - inset("right");
  const bottom = viewportTop + (viewport?.height ?? window.innerHeight) - POPOVER_MARGIN - inset("bottom");
  const rect = trigger.getBoundingClientRect();

  const maxWidth = Math.max(120, right - left);
  const minWidth = Math.min(maxWidth, Math.max(rect.width, 160));
  list.style.minWidth = `${minWidth}px`;
  list.style.maxWidth = `${maxWidth}px`;
  list.style.maxHeight = `${Math.max(120, Math.min(256, bottom - top))}px`;

  const listBounds = list.getBoundingClientRect();
  const below = Math.max(0, bottom - rect.bottom - POPOVER_GAP);
  const above = Math.max(0, rect.top - top - POPOVER_GAP);
  const opensAbove = listBounds.height > below && above > below;
  const available = opensAbove ? above : below;
  if (available >= 96) {
    list.style.maxHeight = `${Math.min(256, available)}px`;
  }

  const finalBounds = list.getBoundingClientRect();
  const suggestedTop = opensAbove ? rect.top - POPOVER_GAP - finalBounds.height : rect.bottom + POPOVER_GAP;
  const suggestedLeft = styles.direction === "rtl" ? rect.right - finalBounds.width : rect.left;
  list.style.top = `${Math.max(top, Math.min(suggestedTop, bottom - finalBounds.height))}px`;
  list.style.left = `${Math.max(left, Math.min(suggestedLeft, right - finalBounds.width))}px`;
}

function nextEnabledIndex(options: readonly SelectOption[], start: number, step: 1 | -1): number {
  if (options.length === 0) return -1;
  let index = start;
  for (let count = 0; count < options.length; count += 1) {
    index = (index + step + options.length) % options.length;
    if (!options[index]?.disabled) return index;
  }
  return -1;
}

export function Select({
  id,
  name,
  value,
  options,
  onChange,
  disabled = false,
  required = false,
  placeholder = "Select…",
  ariaLabel,
  ariaDescribedBy,
  ariaLabelledBy,
  className,
  size = "md",
}: SelectProps) {
  const generatedId = useId();
  const triggerId = id ?? generatedId;
  const listboxId = `${generatedId}-listbox`;
  const triggerRef = useRef<HTMLButtonElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  const [activeIndex, setActiveIndex] = useState(-1);
  const nativePopover = typeof HTMLElement !== "undefined" && typeof HTMLElement.prototype.showPopover === "function";
  const host = open ? triggerRef.current?.closest("dialog") ?? document.body : null;

  const selectedOption = useMemo(
    () => options.find((option) => option.value === value),
    [options, value],
  );

  const openMenu = (preferredIndex?: number) => {
    if (disabled || options.length === 0) return;
    const currentIndex = options.findIndex((option) => option.value === value && !option.disabled);
    const fallback = nextEnabledIndex(options, -1, 1);
    const nextIdx = preferredIndex !== undefined && !options[preferredIndex]?.disabled
      ? preferredIndex
      : currentIndex >= 0
        ? currentIndex
        : fallback;
    setActiveIndex(nextIdx);
    setOpen(true);
  };

  const closeMenu = (restoreFocus = false) => {
    setOpen(false);
    if (restoreFocus) {
      triggerRef.current?.focus({ preventScroll: true });
    }
  };

  const commitValue = (nextValue: string) => {
    onChange(nextValue);
    closeMenu(true);
  };

  useLayoutEffect(() => {
    const node = listRef.current;
    const trigger = triggerRef.current;
    if (!open || !node || !trigger) return;

    trigger.focus({ preventScroll: true });
    if (nativePopover && !node.matches(":popover-open")) node.showPopover();
    const updatePosition = () => positionListbox(trigger, node);
    updatePosition();

    const dismissOutside = (event: Event) => {
      const path = event.composedPath();
      if (!path.includes(trigger) && !path.includes(node)) {
        closeMenu(false);
      }
    };

    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        closeMenu(true);
      }
    };

    const onScroll = (event: Event) => {
      const target = event.target;
      if (target instanceof Node && node.contains(target)) return;
      updatePosition();
    };

    const viewport = window.visualViewport;
    const observer = typeof IntersectionObserver === "undefined" ? null : new IntersectionObserver(entries => {
      if (!entries[0]?.isIntersecting) closeMenu();
    });
    observer?.observe(trigger);
    document.addEventListener("focusin", dismissOutside, true);
    document.addEventListener("pointerdown", dismissOutside, true);
    document.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("resize", updatePosition);
    window.addEventListener("scroll", onScroll, true);
    viewport?.addEventListener("resize", updatePosition);
    viewport?.addEventListener("scroll", updatePosition);

    return () => {
      observer?.disconnect();
      document.removeEventListener("focusin", dismissOutside, true);
      document.removeEventListener("pointerdown", dismissOutside, true);
      document.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("resize", updatePosition);
      window.removeEventListener("scroll", onScroll, true);
      viewport?.removeEventListener("resize", updatePosition);
      viewport?.removeEventListener("scroll", updatePosition);
      if (nativePopover && node.matches(":popover-open")) node.hidePopover();
    };
  }, [open, nativePopover, host]);

  useEffect(() => {
    if (!open || activeIndex < 0) return;
    const node = listRef.current;
    const optionEl = node?.querySelector<HTMLElement>(`[data-option-index="${activeIndex}"]`);
    if (!node || !optionEl) return;
    const top = optionEl.offsetTop;
    const bottom = top + optionEl.offsetHeight;
    if (top < node.scrollTop) node.scrollTop = top;
    else if (bottom > node.scrollTop + node.clientHeight) node.scrollTop = bottom - node.clientHeight;
  }, [open, activeIndex]);

  const handleTriggerKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
    if (disabled) return;
    if (["Enter", " ", "ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) {
      event.stopPropagation();
      if (event.repeat && (event.key === "Enter" || event.key === " ")) {
        event.preventDefault();
        return;
      }
    }
    if (!open) {
      if (event.key === "ArrowDown" || event.key === "Enter" || event.key === " ") {
        event.preventDefault();
        openMenu();
      } else if (event.key === "ArrowUp") {
        event.preventDefault();
        openMenu(nextEnabledIndex(options, 0, -1));
      }
      return;
    }

    if (event.key === "ArrowDown") {
      event.preventDefault();
      setActiveIndex((idx) => nextEnabledIndex(options, idx < 0 ? -1 : idx, 1));
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      setActiveIndex((idx) => nextEnabledIndex(options, idx < 0 ? 0 : idx, -1));
    } else if (event.key === "Home") {
      event.preventDefault();
      setActiveIndex(nextEnabledIndex(options, -1, 1));
    } else if (event.key === "End") {
      event.preventDefault();
      setActiveIndex(nextEnabledIndex(options, 0, -1));
    } else if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      const chosen = activeIndex >= 0 ? options[activeIndex] : undefined;
      if (chosen && !chosen.disabled) {
        commitValue(chosen.value);
      } else {
        closeMenu(true);
      }
    } else if (event.key === "Tab") {
      closeMenu(false);
    } else if (event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey) {
      const needle = event.key.toLowerCase();
      const start = activeIndex >= 0 ? activeIndex : -1;
      for (let offset = 1; offset <= options.length; offset += 1) {
        const candidateIndex = (start + offset) % options.length;
        const candidate = options[candidateIndex];
        if (candidate && !candidate.disabled && candidate.label.toLowerCase().startsWith(needle)) {
          setActiveIndex(candidateIndex);
          break;
        }
      }
    }
  };

  const activeOptionId = open && activeIndex >= 0 ? `${generatedId}-opt-${activeIndex}` : undefined;
  const sizeClass = size === "sm" ? "h-7 px-2 text-xs" : "h-8 px-2.5 text-xs";

  return (
    <>
      <button
        ref={triggerRef}
        id={triggerId}
        type="button"
        role="combobox"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={open ? listboxId : undefined}
        aria-activedescendant={activeOptionId}
        aria-label={ariaLabel}
        aria-describedby={ariaDescribedBy}
        aria-labelledby={ariaLabelledBy}
        aria-required={required || undefined}
        data-value={value}
        disabled={disabled}
        onClick={() => (open ? closeMenu(true) : openMenu())}
        onKeyDown={handleTriggerKeyDown}
        className={`mh-select-trigger inline-flex w-full min-w-0 items-center justify-between gap-2 rounded-md border border-line bg-inset text-left text-ink transition-colors hover:border-line-strong focus-visible:border-brand focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-brand/40 disabled:cursor-not-allowed disabled:opacity-50 ${sizeClass} ${className ?? ""}`}
      >
        <span className={`min-w-0 flex-1 truncate ${selectedOption ? "text-ink" : "text-ink-muted"}`}>
          {selectedOption ? selectedOption.label : placeholder}
        </span>
        <ChevronDown
          aria-hidden="true"
          className={`h-3.5 w-3.5 shrink-0 text-ink-muted transition-transform ${open ? "rotate-180" : ""}`}
        />
      </button>
      {name && <input type="hidden" name={name} value={value} />}
      {host &&
        createPortal(
          <div
            ref={listRef}
            id={listboxId}
            role="listbox"
            tabIndex={-1}
            data-select-listbox="true"
            popover={nativePopover ? "manual" : undefined}
            aria-label={ariaLabel}
            aria-labelledby={ariaLabel ? undefined : (ariaLabelledBy ?? triggerId)}
            onClick={event => event.stopPropagation()}
            className="mh-select-popover"
          >
            {options.map((option, index) => {
              const selected = option.value === value;
              const highlighted = index === activeIndex;
              return (
                <div
                  key={`${option.value}:${index}`}
                  id={`${generatedId}-opt-${index}`}
                  role="option"
                  tabIndex={-1}
                  data-option-index={index}
                  data-value={option.value}
                  aria-selected={selected}
                  aria-disabled={option.disabled || undefined}
                  onMouseMove={() => {
                    if (!option.disabled) setActiveIndex(index);
                  }}
                  onMouseDown={(event) => {
                    // Prevent moving focus off trigger before click commits
                    event.preventDefault();
                  }}
                  onClick={() => {
                    if (!option.disabled) commitValue(option.value);
                  }}
                  className={`flex w-full cursor-pointer items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-left text-xs transition-colors ${
                    option.disabled
                      ? "cursor-not-allowed text-ink-muted opacity-45"
                      : highlighted
                        ? "bg-hover text-ink"
                        : selected
                          ? "bg-brand-soft/60 text-ink"
                          : "text-ink-soft hover:bg-hover hover:text-ink"
                  }`}
                >
                  <span className="min-w-0 flex-1 truncate">{option.label}</span>
                  {selected && <Check aria-hidden="true" className="h-3.5 w-3.5 shrink-0 text-brand-ink" />}
                </div>
              );
            })}
          </div>,
          host,
        )}
    </>
  );
}

export interface SwitchProps {
  id?: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
  disabled?: boolean;
  ariaLabel?: string;
  ariaDescribedBy?: string;
  className?: string;
}

export function Switch({
  id,
  checked,
  onChange,
  disabled = false,
  ariaLabel,
  ariaDescribedBy,
  className,
}: SwitchProps) {
  return (
    <span className={`relative inline-flex h-[18px] w-8 shrink-0 items-center ${className ?? ""}`}>
      <input
        id={id}
        type="checkbox"
        role="switch"
        checked={checked}
        disabled={disabled}
        aria-label={ariaLabel}
        aria-describedby={ariaDescribedBy}
        onChange={(event) => { if (!disabled) onChange(event.currentTarget.checked); }}
        className="peer absolute inset-0 z-10 m-0 h-full w-full cursor-pointer appearance-none rounded-full opacity-0 disabled:cursor-not-allowed"
      />
      <span
        aria-hidden="true"
        className="pointer-events-none relative inline-flex h-[18px] w-8 items-center rounded-full border border-transparent bg-line-strong transition-colors peer-hover:bg-ink-muted/60 peer-checked:bg-brand peer-checked:peer-hover:bg-brand-hover peer-focus-visible:outline-2 peer-focus-visible:outline-offset-2 peer-focus-visible:outline-brand-ink peer-disabled:opacity-45 after:absolute after:left-[2px] after:h-3.5 after:w-3.5 after:rounded-full after:bg-white after:shadow-xs after:transition-transform peer-checked:after:translate-x-[14px]"
      />
    </span>
  );
}

export interface CheckboxProps {
  id?: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
  disabled?: boolean;
  ariaLabel?: string;
  ariaDescribedBy?: string;
  className?: string;
}

export function Checkbox({
  id,
  checked,
  onChange,
  disabled = false,
  ariaLabel,
  ariaDescribedBy,
  className,
}: CheckboxProps) {
  return (
    <span className={`relative inline-flex h-4 w-4 shrink-0 items-center justify-center ${className ?? ""}`}>
      <input
        id={id}
        type="checkbox"
        checked={checked}
        disabled={disabled}
        aria-label={ariaLabel}
        aria-describedby={ariaDescribedBy}
        onChange={(event) => onChange(event.currentTarget.checked)}
        className="peer absolute inset-0 z-10 m-0 h-full w-full cursor-pointer appearance-none rounded-sm opacity-0 disabled:cursor-not-allowed"
      />
      <span
        aria-hidden="true"
        className="pointer-events-none flex h-4 w-4 items-center justify-center rounded-sm border border-line-strong bg-inset text-transparent transition-colors peer-hover:border-ink-muted peer-checked:border-brand peer-checked:bg-brand peer-checked:text-on-brand peer-focus-visible:outline-2 peer-focus-visible:outline-offset-2 peer-focus-visible:outline-brand-ink peer-disabled:opacity-45"
      >
        <Check className="h-3 w-3" strokeWidth={3} />
      </span>
    </span>
  );
}

export interface SearchInputProps {
  id?: string;
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
  ariaLabel?: string;
  maxLength?: number;
  autoFocus?: boolean;
  size?: "sm" | "md";
  className?: string;
  inputClassName?: string;
  inputRef?: RefObject<HTMLInputElement | null>;
  onKeyDown?: (event: KeyboardEvent<HTMLInputElement>) => void;
}

export function SearchInput({
  id,
  value,
  onChange,
  placeholder,
  ariaLabel,
  maxLength,
  autoFocus,
  size = "md",
  className,
  inputClassName,
  inputRef,
  onKeyDown,
}: SearchInputProps) {
  const internalRef = useRef<HTMLInputElement>(null);
  const ref = inputRef ?? internalRef;
  return (
    <div className={`relative flex min-w-0 items-center ${className ?? ""}`}>
      <Search aria-hidden="true" className="pointer-events-none absolute left-2.5 h-3.5 w-3.5 text-ink-muted" />
      <input
        ref={ref}
        id={id}
        type="search"
        value={value}
        placeholder={placeholder}
        aria-label={ariaLabel}
        maxLength={maxLength}
        autoFocus={autoFocus}
        onKeyDown={onKeyDown}
        onChange={(event) => onChange(event.currentTarget.value)}
        className={`mh-input pl-8 ${value ? "pr-7" : "pr-2.5"} ${size === "sm" ? "h-7 text-xs" : ""} ${inputClassName ?? ""}`}
      />
      {value && (
        <button
          type="button"
          aria-label="Clear search"
          onClick={() => {
            onChange("");
            ref.current?.focus();
          }}
          className="absolute right-1.5 inline-flex h-5 w-5 items-center justify-center rounded-md text-ink-muted transition-colors hover:bg-hover hover:text-ink"
        >
          <X className="h-3 w-3" />
        </button>
      )}
    </div>
  );
}

export interface DisclosureProps {
  label: ReactNode;
  ariaLabel?: string;
  defaultOpen?: boolean;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  children: ReactNode;
  className?: string;
  buttonClassName?: string;
  contentClassName?: string;
}

export function Disclosure({
  label,
  ariaLabel,
  defaultOpen = false,
  open: controlledOpen,
  onOpenChange,
  children,
  className,
  buttonClassName,
  contentClassName,
}: DisclosureProps) {
  const [uncontrolledOpen, setUncontrolledOpen] = useState(defaultOpen);
  const contentId = useId();
  const isOpen = controlledOpen !== undefined ? controlledOpen : uncontrolledOpen;
  const toggle = () => {
    const next = !isOpen;
    if (controlledOpen === undefined) setUncontrolledOpen(next);
    onOpenChange?.(next);
  };

  return (
    <div className={className}>
      <button
        type="button"
        aria-label={ariaLabel}
        aria-expanded={isOpen}
        aria-controls={isOpen ? contentId : undefined}
        onClick={toggle}
        className={`inline-flex items-center gap-1.5 rounded-md py-1 text-xs font-medium text-ink-soft transition-colors hover:text-ink ${buttonClassName ?? ""}`}
      >
        <ChevronRight
          aria-hidden="true"
          className={`h-3.5 w-3.5 shrink-0 text-ink-muted transition-transform ${isOpen ? "rotate-90" : ""}`}
        />
        <span>{label}</span>
      </button>
      {isOpen && (
        <div id={contentId} className={contentClassName ?? "mt-2"}>
          {children}
        </div>
      )}
    </div>
  );
}
