import { useCallback, useEffect, useState } from "react";
import { BootView } from "@/views/BootView";
import { AuthView } from "@/views/AuthView";
import { ImportDialog } from "@/components/import/ImportDialog";
import { CommandPalette } from "@/components/layout/CommandPalette";
import { NowPlayingView } from "@/views/NowPlayingView";
import { QueueDrawer } from "@/components/queue/QueueDrawer";
import { PlayerBar } from "@/components/layout/PlayerBar";
import { Sidebar } from "@/components/layout/Sidebar";
import { TitleBar } from "@/components/layout/TitleBar";
import { TopBar } from "@/components/layout/TopBar";
import { ToastViewport } from "@/components/ui/ToastViewport";
import { CanvasBg } from "@/components/ui/CanvasBg";
import { discordApi } from "@/services/discordApi";
import { setDiscordSettings, startDiscordPresenceSync } from "@/services/discordPresence";
import { useLibraryStore } from "@/store/libraryStore";
import { useCatalogStore } from "@/store/catalogStore";
import { useAuthStore } from "@/store/authStore";
import { currentTrack, usePlayerStore } from "@/store/playerStore";
import type { PlayerTrack } from "@/playback/types";
import { Router } from "./Router";
import { perfLogEvent } from "@/services/perfApi";
import { useRoute } from "@/store/navigationStore";
import { useSettingsStore } from "@/store/settingsStore";

const DESKTOP_QUEUE = "(min-width: 1170px)";

export function App() {
  const [bootComplete, setBootComplete] = useState(false);
  const [nowPlayingOpen, setNowPlayingOpen] = useState(false);
  const closeNowPlaying = useCallback(() => setNowPlayingOpen(false), []);
  const initialize = useAuthStore((s) => s.initialize);
  const route = useRoute();
  const reduceMotion = useSettingsStore((state) => state.reduceMotion);
  const openNowPlaying = useCallback(() => setNowPlayingOpen(true), []);
  const [wide, setWide] = useState(() => window.matchMedia(DESKTOP_QUEUE).matches);
  const [dockedOpen, setDockedOpen] = useState(true);
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [recent, setRecent] = useState<PlayerTrack[]>([]);
  const docked = wide && (route.page === "home" || nowPlayingOpen);
  const queueOpen = docked ? dockedOpen : drawerOpen;

  function toggleQueue() {
    perfLogEvent(crypto.randomUUID(), null, "queue.button_clicked", null);
    if (docked) setDockedOpen((open) => !open);
    else setDrawerOpen((open) => !open);
  }

  function closeQueue() {
    if (docked) {
      setDockedOpen(false);
      const queueTrigger = nowPlayingOpen ? ".now-playing-view" : ".app-transport";
      document.querySelector<HTMLElement>(`${queueTrigger} [aria-label="Queue"]`)?.focus();
    } else {
      setDrawerOpen(false);
    }
  }

  useEffect(() => {
    const query = window.matchMedia(DESKTOP_QUEUE);
    const sync = () => {
      setWide(query.matches);
      setDrawerOpen(false);
    };
    query.addEventListener("change", sync);
    return () => query.removeEventListener("change", sync);
  }, []);

  useEffect(() => usePlayerStore.subscribe((state, previous) => {
    if (state.status !== "playing") return;
    const track = currentTrack(state);
    if (!track || (previous.status === "playing" && track.id === currentTrack(previous)?.id)) return;
    setRecent((items) => items[0] === track ? items : [track, ...items.filter((item) => item.id !== track.id)].slice(0, 6));
  }), []);

  useEffect(() => {
    const root = document.documentElement;
    root.toggleAttribute("data-reduce-motion", reduceMotion);
    return () => { root.removeAttribute("data-reduce-motion"); };
  }, [reduceMotion]);

  useEffect(() => {
    void initialize();
  }, [initialize]);

  useEffect(() => {
    // Resolve and attach MPV (or the HTML fallback) while the boot screen is visible,
    // rather than adding the engine-selection IPC round trip to the first Play click.
    usePlayerStore.getState().prepareEngine();
    const catalog = useCatalogStore.getState();
    if (catalog.status === "idle") void catalog.loadHome();
    void useLibraryStore.getState().refresh();
    perfLogEvent(crypto.randomUUID(), null, "app.mounted", null);
    startDiscordPresenceSync();
    void discordApi.getSettings().then(setDiscordSettings).catch(() => {});
  }, []);

  if (!bootComplete) {
    return <BootView onComplete={() => setBootComplete(true)} />;
  }

  return (
    <div className="app-frame relative isolate flex h-full flex-col bg-app text-fg"
      data-now-playing={nowPlayingOpen || undefined}>
      {route.page === "auth" ? (
        <><TitleBar overlay /><AuthView /></>
      ) : (
        <div className="app-shell">
          <a className="app-skip-link" href="#app-main" onClick={(event) => {
            event.preventDefault();
            document.getElementById("app-main")?.focus({ preventScroll: true });
          }}>Skip to content</a>
          <Sidebar onNavigate={closeNowPlaying} />
          <div className="app-workspace" data-docked={docked && queueOpen || undefined}>
            <CanvasBg paused={nowPlayingOpen} />
            <TopBar onCloseNowPlaying={nowPlayingOpen ? closeNowPlaying : undefined} />
            <main id="app-main" className="app-page-content" tabIndex={-1}>
              <div key={route.page} className="app-route" hidden={nowPlayingOpen}><Router recent={recent} /></div>
              {nowPlayingOpen && <NowPlayingView onClose={closeNowPlaying} onToggleQueue={toggleQueue} queueOpen={queueOpen} />}
            </main>
            {docked && queueOpen && <QueueDrawer docked onClose={closeQueue} onNavigate={closeNowPlaying} />}
          </div>
          {!nowPlayingOpen && <PlayerBar onOpenNowPlaying={openNowPlaying} onToggleQueue={toggleQueue} queueOpen={queueOpen} />}
          {!docked && queueOpen && <QueueDrawer onClose={closeQueue} onNavigate={closeNowPlaying} />}
        </div>
      )}
      {route.page !== "auth" && <CommandPalette onOpenNowPlaying={openNowPlaying} onNavigate={closeNowPlaying} />}
      {route.page !== "auth" && <ImportDialog />}
      <ToastViewport />
    </div>
  );
}
