import { shortcut } from "../utils/shortcuts";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { ChevronDown, Search, type LucideIcon } from "lucide-react";

export interface Tool {
  label: string;
  group: string;
  icon: LucideIcon;
  run: () => void;
  hint?: string;
  keywords?: string;
  shortcut?: string;
  disabled?: boolean;
  pinned?: boolean;
}

interface Props {
  label: string;
  tools: Tool[];
  primary?: boolean;
}

// Use the same actions for the DAX shortcuts, the overflow list and search.
export function ToolMenu({ label, tools, primary = false }: Props) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const search = useRef<HTMLInputElement>(null);
  const returnTo = useRef<HTMLElement | null>(null);

  function show() {
    setQuery("");
    setOpen(true);
  }

  function dismiss() {
    setOpen(false);
    (returnTo.current?.isConnected ? returnTo.current : trigger.current)?.focus();
    returnTo.current = null;
  }

  useEffect(() => {
    if (!primary) return;
    function onShortcut(e: KeyboardEvent) {
      if (!(e.metaKey || e.ctrlKey) || !e.shiftKey || e.key.toLowerCase() !== "p" ||
          e.defaultPrevented || document.querySelector(".modal-backdrop, .analysis-panel:not([hidden]) .analysis-surface.expanded")) return;
      e.preventDefault();
      if (open) dismiss();
      else {
        returnTo.current = document.activeElement as HTMLElement;
        show();
      }
    }
    window.addEventListener("keydown", onShortcut);
    return () => window.removeEventListener("keydown", onShortcut);
  }, [primary, open]);

  useLayoutEffect(() => {
    if (!open) return;
    const position = () => {
      const rect = trigger.current!.getBoundingClientRect();
      const element = panel.current!;
      element.style.top = rect.bottom + 6 + "px";
      element.style.right = Math.max(10, window.innerWidth - rect.right) + "px";
      element.style.maxHeight = Math.max(180, window.innerHeight - rect.bottom - 22) + "px";
    };
    function outside(e: Event) {
      if (panel.current?.contains(e.target as Node) || trigger.current?.contains(e.target as Node)) return;
      returnTo.current = null;
      setOpen(false);
    }
    position();
    search.current?.focus();
    window.addEventListener("resize", position);
    document.addEventListener("pointerdown", outside, true);
    document.addEventListener("focusin", outside, true);
    return () => {
      window.removeEventListener("resize", position);
      document.removeEventListener("pointerdown", outside, true);
      document.removeEventListener("focusin", outside, true);
    };
  }, [open]);

  const words = query.toLowerCase().trim().split(/\s+/);
  const matches = tools.filter((t) => {
    const text = [t.group, t.label, t.hint, t.keywords].join(" ").toLowerCase();
    return words.every((word) => text.includes(word));
  });
  const groups = [...new Set(matches.map((tool) => tool.group))];

  return <>
    <button className="btn tools-trigger" aria-haspopup="dialog" aria-expanded={open} ref={trigger}
      title={primary ? shortcut("Search tools and commands (⌘⇧P)") : "All DAX tools"}
      onClick={() => open ? dismiss() : show()}>
      {label} <ChevronDown size={13} />
    </button>
    {open && (
      <div role="dialog" aria-label={label} className="tool-menu" ref={panel}
        onMouseDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          const entries = [...e.currentTarget.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")];
          if (e.key === "Escape") {
            e.preventDefault();
            dismiss();
          } else if ((e.key === "ArrowDown" || e.key === "ArrowUp") && entries.length) {
            e.preventDefault();
            const i = entries.indexOf(document.activeElement as HTMLButtonElement);
            const next = i === -1 ? (e.key === "ArrowDown" ? 0 : entries.length - 1) : i + (e.key === "ArrowDown" ? 1 : -1);
            (entries[next] ?? search.current)?.focus();
          } else if (e.key === "Enter" && e.target === search.current && !e.nativeEvent.isComposing) {
            e.preventDefault();
            entries[0]?.click();
          }
        }}>
        <label className="tool-search">
          <Search size={15} />
          <input ref={search} placeholder={primary ? "Find a tool…" : "Find a DAX tool…"}
            value={query} onChange={(e) => setQuery(e.target.value)} aria-label="Search tools" />
          <kbd>Esc</kbd>
        </label>
        <div className="tool-list">
          {groups.map((group) => (
            <section key={group} aria-label={group}>
              <h4>{group}</h4>
              {matches.filter((t) => t.group === group).map(({ label, icon: Icon, run, disabled, hint, shortcut }) => (
                <button type="button" key={label} className="tool-action" title={hint} disabled={disabled}
                  onClick={() => { dismiss(); run(); }}>
                  <Icon size={15} /><span>{label}</span>{shortcut && <kbd>{shortcut}</kbd>}
                </button>
              ))}
            </section>
          ))}
          {!matches.length && <div className="tool-empty">No matching tools. Try another name.</div>}
        </div>
      </div>
    )}
  </>;
}
