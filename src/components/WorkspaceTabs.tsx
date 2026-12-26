import { shortcut } from "../utils/shortcuts";
import { useLayoutEffect, useRef, type ReactNode } from "react";
import { Database, FileCode2, Gauge, GitBranch, Network, PanelLeft, Plus, Workflow, X } from "lucide-react";
import { isAnalysis, type WorkspaceTab } from "../utils/workspaceTabs";

const icons = { trace: Workflow, diagram: Network, measures: GitBranch, vertipaq: Gauge };

interface Props {
  tabs: WorkspaceTab[];
  activeId: string;
  explorerVisible: boolean;
  toggleExplorer: () => void;
  select: (id: string) => void;
  close: (id: string) => void;
  newQuery: () => void;
  menu: (tab: WorkspaceTab, x: number, y: number) => void;
  children: ReactNode;
}

export function WorkspaceTabs({ tabs, activeId, explorerVisible, toggleExplorer,
  select, close, newQuery, menu, children }: Props) {
  const strip = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const el = strip.current;
    if (!el) return;
    const reveal = () => el.querySelector(".tab-item.active")?.scrollIntoView({ block: "nearest", inline: "nearest" });
    reveal();
    const observer = new ResizeObserver(reveal);
    observer.observe(el);
    return () => observer.disconnect();
  }, [activeId, tabs.length]);

  if (!tabs.length) return null;
  return (
    <div className="tab-bar">
      <button className="btn btn-ghost tab-icon" title={explorerVisible ? "Hide Object Explorer" : "Show Object Explorer"}
        aria-label="Object Explorer" aria-pressed={explorerVisible} onClick={toggleExplorer}>
        <PanelLeft size={15} />
      </button>
      <div className="tab-strip" role="tablist" aria-label="Workspace" ref={strip}>
        {tabs.map((tab, index) => {
          const active = tab.id === activeId;
          const analysis = isAnalysis(tab);
          const Icon = analysis ? icons[tab.kind] : tab.definitionPreview ? FileCode2 : Database;
          const title = analysis ? tab.title + "\n" + tab.sourceLabel : tab.title;
          return (
            <div key={tab.id} className={`tab-item${active ? " active" : ""}`} role="presentation" title={title}
              onContextMenu={(event) => {
                event.preventDefault();
                event.stopPropagation();
                menu(tab, event.clientX, event.clientY);
              }}>
              <button type="button" role="tab" className="tab-open" id={`tab-${tab.id}`}
                aria-selected={active} tabIndex={active ? 0 : -1}
                aria-controls={analysis ? tab.id : "query-workspace"}
                onClick={() => select(tab.id)}
                onKeyDown={(e) => {
                  const key = e.key;
                  if (key === "Delete") { e.preventDefault(); close(tab.id); return; }
                  if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(key)) return;
                  e.preventDefault();
                  const to = key === "Home" ? 0 : key === "End" ? tabs.length - 1
                    : (index + (key === "ArrowLeft" ? -1 : 1) + tabs.length) % tabs.length;
                  select(tabs[to].id);
                  document.getElementById("tab-" + tabs[to].id)?.focus();
                }}>
                <Icon size={13} aria-hidden className={analysis ? "analysis-icon" : ""} />
                <span className="tab-title">{tab.title}</span>
                {!analysis && tab.dirty && <span aria-label="Unsaved">•</span>}
                {!analysis && tab.running && <span aria-label="Running" className="running-dot" />}
              </button>
              <button className="tab-close" type="button" title="Close Tab" aria-label={`Close ${tab.title}`}
                tabIndex={active ? 0 : -1} onClick={() => close(tab.id)}>
                <X size={12} />
              </button>
            </div>
          );
        })}
      </div>
      <button className="btn btn-ghost tab-icon" title={shortcut("New Query Tab (⌘T)")} onClick={newQuery}>
        <Plus size={15} />
      </button>
      <div className="tab-bar-actions">{children}</div>
    </div>
  );
}
