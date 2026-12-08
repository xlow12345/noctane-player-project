import { useEffect, useState } from "react";
import { BootView } from "@/views/BootView";
import { AuthView } from "@/views/AuthView";
import { ImportDialog } from "@/components/import/ImportDialog";
import { CommandPalette } from "@/components/layout/CommandPalette";
import { NowPlayingView } from "@/views/NowPlayingView";
import { PlayerBar } from "@/components/layout/PlayerBar";
import { Sidebar } from "@/components/layout/Sidebar";
import { TitleBar } from "@/components/layout/TitleBar";
import { TopBar } from "@/components/layout/TopBar";
import { CanvasBg } from "@/components/ui/CanvasBg";
import { discordApi } from "@/services/discordApi";
import { setDiscordSettings, startDiscordPresenceSync } from "@/services/discordPresence";
import { useLibraryStore } from "@/store/libraryStore";
import { useCatalogStore } from "@/store/catalogStore";
import { useAuthStore } from "@/store/authStore";
import { usePlayerStore } from "@/store/playerStore";
import { Router } from "./Router";
import { perfLogEvent } from "@/services/perfApi";
import { useRoute } from "@/store/navigationStore";

export function App() {
  const [bootComplete, setBootComplete] = useState(false);
  const [nowPlayingOpen, setNowPlayingOpen] = useState(false);
  const initialize = useAuthStore((s) => s.initialize);
  const route = useRoute();

  useEffect(() => {
    void initialize();
  }, [initialize]);

  useEffect(() => {
    // Resolve and attach MPV (or the HTML fallback) while the boot screen is visible,
    // rather than adding the engine-selection IPC round trip to the first Play click.
    usePlayerStore.getState().prepareEngine();
    void useCatalogStore.getState().loadHome();
    void useLibraryStore.getState().refresh();
    perfLogEvent(crypto.randomUUID(), null, "app.mounted", null);
    startDiscordPresenceSync();
    void discordApi.getSettings().then(setDiscordSettings).catch(() => {});
  }, []);

  if (!bootComplete) {
    return <BootView onComplete={() => setBootComplete(true)} />;
  }

  return (
    <div className="relative isolate flex h-full flex-col bg-app text-fg">
      <CanvasBg disabled={false} brightnessScale={0.25} className="z-0 pointer-events-none" />
      <TitleBar overlay={route.page === "auth"} />
      {route.page === "auth" ? (
        <AuthView />
      ) : (
        <div className="lovable-shell relative z-10 min-h-0 flex-1">
          <Sidebar />
          <div className="lovable-main-panel glass-panel">
            <TopBar />
            <main className="lovable-page-content"><Router /></main>
          </div>
          <PlayerBar onOpenNowPlaying={() => setNowPlayingOpen(true)} />
        </div>
      )}
      {route.page !== "auth" && <CommandPalette onOpenNowPlaying={() => setNowPlayingOpen(true)} />}
      {route.page !== "auth" && nowPlayingOpen && <NowPlayingView isOpen={nowPlayingOpen} onClose={() => setNowPlayingOpen(false)} />}
      {route.page !== "auth" && <ImportDialog />}
    </div>
  );
}
