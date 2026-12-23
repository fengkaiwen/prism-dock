import React, { useEffect } from "react";
import { RotateCcw, X } from "lucide-react";
import { useAppStore } from "./stores/appStore";
import { api } from "./lib/ipc";
import type { BackendEvent, NodeDerivedUpdate } from "./types/prism";
import { Titlebar } from "./components/Titlebar";
import { Sidebar } from "./components/Sidebar";
import { ProWorkspace } from "./components/ProWorkspace";
import { SimpleWorkspace } from "./components/SimpleWorkspace";
import { LogDrawer } from "./components/LogDrawer";
import { AgentPanel } from "./components/AgentPanel";
import { AddServerModal } from "./components/AddServerModal";
import { DeleteServerModal } from "./components/DeleteServerModal";
import { AlertSettingsModal } from "./components/AlertSettingsModal";
import { AssistAuditModal, VendorCenterModal } from "./components/VendorCenterModal";
import { HelpModal, QuickFixModal } from "./components/QuickFixAndHelpModals";

export const App: React.FC = () => {
  const uiPrefs = useAppStore((s) => s.uiPrefs);
  const viewMode = useAppStore((s) => s.viewMode);
  const hydrate = useAppStore((s) => s.hydrate);
  const applyBackendEvent = useAppStore((s) => s.applyBackendEvent);
  const applyNodeDerived = useAppStore((s) => s.applyNodeDerived);
  const toasts = useAppStore((s) => s.toasts);
  const dismissToast = useAppStore((s) => s.dismissToast);

  useEffect(() => {
    const root = document.documentElement;
    root.setAttribute("data-theme", uiPrefs.is_light ? "light" : "dark");
    root.style.setProperty("--glass-alpha", String(uiPrefs.glass_alpha));
  }, [uiPrefs.is_light, uiPrefs.glass_alpha]);

  useEffect(() => {
    let unlistenBackend: (() => void) | null = null;
    let unlistenDerived: (() => void) | null = null;
    let disposed = false;
    let ready = false;
    const pending: Array<
      | { kind: "backend"; ev: BackendEvent }
      | { kind: "derived"; upd: NodeDerivedUpdate }
    > = [];

    (async () => {
      // Subscribe BEFORE requesting the initial snapshot so burst startup events are never dropped
      const [u1, u2] = await Promise.all([
        api.onBackendEvent((ev) => {
          if (disposed) return;
          if (!ready) {
            pending.push({ kind: "backend", ev });
          } else {
            applyBackendEvent(ev);
          }
        }),
        api.onNodeDerived((upd) => {
          if (disposed) return;
          if (!ready) {
            pending.push({ kind: "derived", upd });
          } else {
            applyNodeDerived(upd);
          }
        }),
      ]);

      if (disposed) {
        u1();
        u2();
        return;
      }
      unlistenBackend = u1;
      unlistenDerived = u2;

      try {
        const snap = await api.getInitialState();
        if (disposed) return;
        hydrate(snap);
      } catch (e) {
        console.error("Failed to hydrate initial state:", e);
      }

      ready = true;
      for (const item of pending) {
        if (disposed) break;
        if (item.kind === "backend") {
          applyBackendEvent(item.ev);
        } else {
          applyNodeDerived(item.upd);
        }
      }
      pending.length = 0;
    })();

    return () => {
      disposed = true;
      unlistenBackend?.();
      unlistenDerived?.();
    };
  }, [hydrate, applyBackendEvent, applyNodeDerived]);

  return (
    <div className="prism-window-shell flex flex-col">
      <Titlebar />

      <div className="flex-1 flex min-h-0 overflow-hidden">
        <Sidebar />
        <main className="flex-1 flex flex-col min-w-0 min-h-0 overflow-hidden">
          {viewMode === "simple" ? <SimpleWorkspace /> : <ProWorkspace />}
          <LogDrawer />
        </main>
        <AgentPanel />
      </div>

      {/* Modals */}
      <AddServerModal />
      <DeleteServerModal />
      <AlertSettingsModal />
      <VendorCenterModal />
      <AssistAuditModal />
      <QuickFixModal />
      <HelpModal />

      {/* Toast Stack */}
      {toasts.length > 0 && (
        <div className="fixed bottom-4 right-4 z-[60] flex flex-col gap-2 max-w-md">
          {toasts.map((t) => (
            <div
              key={t.id}
              className="glass-modal px-3.5 py-2.5 text-[12px] flex items-center gap-2.5 shadow-lg"
              style={{
                borderColor: t.isError
                  ? "color-mix(in srgb, var(--destructive) 45%, var(--border))"
                  : "var(--border)",
              }}
            >
              <span
                className="flex-1"
                style={{ color: t.isError ? "var(--destructive)" : "var(--fg)" }}
              >
                {t.text}
              </span>
              {t.undoTrashDir && (
                <button
                  type="button"
                  onClick={() => {
                    api
                      .sendBackend({
                        type: "UndoDeleteServer",
                        data: { trash_dir: t.undoTrashDir! },
                      })
                      .catch(() => {});
                    dismissToast(t.id);
                  }}
                  className="btn-primary px-2 py-0.5 text-[11px] flex items-center gap-1 shrink-0 cursor-pointer"
                >
                  <RotateCcw className="w-3 h-3" />
                  <span>撤销删除</span>
                </button>
              )}
              <button
                type="button"
                onClick={() => dismissToast(t.id)}
                className="text-[var(--fg-muted)] hover:text-[var(--fg)] cursor-pointer shrink-0"
              >
                <X className="w-3.5 h-3.5" />
              </button>
            </div>
          ))}
        </div>
      )}
    </div>
  );
};

export default App;
