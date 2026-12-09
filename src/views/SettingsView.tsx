import { useCallback, useEffect, useRef, useState } from "react";
import { Check, CircleAlert, Database, Disc3, Download, FolderOpen, KeyRound, Loader2, LogIn, LogOut, Music, PlugZap, RefreshCw, RotateCcw, Save, Search, Settings, Trash2, User, Zap } from "lucide-react";
import { Button } from "@/components/ui/Button";
import { GlassPanel } from "@/components/ui/GlassPanel";
import { cn } from "@/utils/cn";
import { catalogApi } from "@/services/catalogApi";
import { authApi } from "@/services/authApi";
import { cacheApi, type CacheStatus, type ClearCacheResult, type EnforceCacheLimitResult } from "@/services/cacheApi";
import { discordApi } from "@/services/discordApi";
import { artworkLogOpen, perfLogExport } from "@/services/perfApi";
import { setDiscordSettings, syncDiscordPresence, refreshConnectionStatus } from "@/services/discordPresence";
import { errorMessage, libraryApi, onScanProgress, pickMusicFolders } from "@/services/libraryApi";
import { currentTrack, usePlayerStore, useProgressStore } from "@/store/playerStore";
import { useCatalogStore } from "@/store/catalogStore";
import { useLibraryStore } from "@/store/libraryStore";
import { navigate } from "@/store/navigationStore";
import { useAuthStore } from "@/store/authStore";
import { selectionAccent, selectionAccents, useSettingsStore } from "@/store/settingsStore";
import type { ProviderInfo, ProviderState } from "@/types/catalog";
import { DEFAULT_DISCORD_SETTINGS, type DiscordSettings } from "@/types/catalog";
import { ArtworkCacheSection } from "@/components/settings/ArtworkCacheSection";
import { BackgroundStudio } from "@/components/settings/BackgroundStudio";

const STATE_LABELS: Record<ProviderState, string> = {
  connected: "Connected",
  availableWithoutAccount: "Available, no account needed",
  requiresApiKey: "Requires API key",
  requiresCommercialAccess: "Requires commercial access or approval",
  disabled: "Disabled",
  unverified: "Not verified",
  temporarilyUnavailable: "Temporarily unavailable",
};

const GOOD: ProviderState[] = ["connected", "availableWithoutAccount"];

function capabilityList(p: ProviderInfo): string[] {
  const c = p.capabilities;
  return [
    c.stream ? "full-length playback" : "metadata only",
    c.searchTracks && "track search",
    c.searchArtists && "artist search",
    c.searchAlbums && "album search",
    c.artistDetail && "artist pages",
    c.albumDetail && "album pages",
    c.pagination && "paging",
  ].filter((x): x is string => Boolean(x));
}

function when(seconds: number | null): string {
  return seconds ? new Date(seconds * 1000).toLocaleString() : "never";
}

function Switch({ checked, onChange, label }: { checked: boolean; onChange: (on: boolean) => void; label: string }) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      title={label}
      onClick={() => onChange(!checked)}
      className={cn("relative h-5 w-9 shrink-0 rounded-full transition-colors", checked ? "bg-accent" : "bg-white/15")}
    >
      <span className={cn("absolute top-0.5 h-4 w-4 rounded-full bg-fg transition-all", checked ? "left-[18px]" : "left-0.5")} />
    </button>
  );
}

function Credentials({ provider, run, busy }: { provider: ProviderInfo; run: (job: () => Promise<void>, ok?: string) => void; busy: boolean }) {
  const [values, setValues] = useState<Record<string, string>>({});
  const filled = Object.fromEntries(Object.entries(values).filter(([, v]) => v.trim()));
  const anyConfigured = provider.credentials.some((c) => c.configured);

  return (
    <form
      className="mt-3 flex flex-col gap-2"
      onSubmit={(e) => {
        e.preventDefault();
        if (Object.keys(filled).length === 0) return;
        run(async () => {
          await catalogApi.configureProvider(provider.id, filled);
          setValues({});
        }, "Verified with the provider and saved.");
      }}
    >
      <div className="flex flex-wrap gap-2">
        {provider.credentials.map((c) => (
          <label key={c.key} className="flex flex-col gap-1 text-xs text-fg-faint">
            {c.label}
            <input
              type={c.secret ? "password" : "text"}
              value={values[c.key] ?? ""}
              onChange={(e) => setValues((v) => ({ ...v, [c.key]: e.target.value }))}
              placeholder={c.configured ? "Set (enter a new one to replace)" : "Not set"}
              autoComplete="off"
              spellCheck={false}
              className="h-9 w-64 rounded-md bg-surface px-3 text-sm text-fg placeholder:text-fg-faint focus:outline-none focus:ring-1 focus:ring-accent"
            />
          </label>
        ))}
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <Button type="submit" variant="primary" disabled={busy || Object.keys(filled).length === 0}>
          <KeyRound className="h-4 w-4" />
          Verify and save
        </Button>
        {anyConfigured && (
          <>
            <Button disabled={busy} onClick={() => run(() => catalogApi.checkProvider(provider.id), "Connection works.")}>
              <PlugZap className="h-4 w-4" />
              Test connection
            </Button>
            <Button variant="ghost" disabled={busy} onClick={() => run(() => catalogApi.clearCredentials(provider.id), "Credentials removed.")}>
              Remove credentials
            </Button>
          </>
        )}
      </div>
    </form>
  );
}

function ProviderCard({ provider, onChanged }: { provider: ProviderInfo; onChanged: () => void }) {
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<{ ok: boolean; text: string } | null>(null);
  const good = GOOD.includes(provider.state);
  const Icon = good ? Check : CircleAlert;

  const run = (job: () => Promise<void>, ok?: string) => {
    setBusy(true);
    setMessage(null);
    job()
      .then(() => ok && setMessage({ ok: true, text: ok }))
      .catch((e) => setMessage({ ok: false, text: errorMessage(e) }))
      .finally(() => {
        setBusy(false);
        onChanged();
        void useCatalogStore.getState().loadHome(true);
      });
  };

  return (
    <li className={cn("rounded-lg bg-elevated p-4", !provider.enabled && "opacity-80")}>
      <div className="flex items-center gap-3">
        <span className="font-medium">{provider.name}</span>
        <span className={cn("inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px]", good ? "bg-accent/15 text-accent" : "bg-white/10 text-fg-dim")}>
          <Icon className="h-3 w-3" />
          {STATE_LABELS[provider.state]}
        </span>
        <span className="ml-auto flex items-center gap-2 text-xs text-fg-faint">
          {provider.enabled ? "On" : "Off"}
          <Switch
            checked={provider.enabled}
            label={`${provider.enabled ? "Turn off" : "Turn on"} ${provider.name}`}
            onChange={(on) => run(() => catalogApi.setEnabled(provider.id, on))}
          />
        </span>
      </div>
      <p className="mt-2 text-sm text-fg-dim">{provider.statusMessage}</p>
      <p className="mt-1 text-xs text-fg-faint">Provides: {capabilityList(provider).join(" · ")}</p>
      <p className="mt-1 text-xs text-fg-faint">
        Last successful check: {when(provider.lastCheckedAt)}
        {provider.lastCheckError && <span className="text-danger"> · Last attempt failed: {provider.lastCheckError}</span>}
      </p>
      {provider.configHint && <p className="mt-1 text-xs text-fg-faint">{provider.configHint}</p>}
      {provider.credentials.length > 0 && <Credentials provider={provider} run={run} busy={busy} />}
      {provider.approvalRequired && (
        <label className="mt-3 flex items-start gap-2 text-xs text-fg-dim">
          <input
            type="checkbox"
            checked={provider.approved}
            disabled={busy}
            onChange={(e) => run(() => catalogApi.setApproved(provider.id, e.target.checked))}
            className="mt-0.5"
          />
          <span>I confirm: {provider.approvalRequired}</span>
        </label>
      )}
      {busy && <p className="mt-2 flex items-center gap-2 text-sm text-fg-dim"><Loader2 className="h-4 w-4 animate-spin" /> Working…</p>}
      {message && <p className={cn("mt-2 text-sm", message.ok ? "text-fg-dim" : "text-danger")} role="status">{message.text}</p>}
    </li>
  );
}

function AudioEngineRow() {
  const engine = usePlayerStore((s) => s.engine);
  return (
    <div className="mb-8 rounded-lg bg-elevated p-4">
      <div className="flex items-center gap-3">
        <span className="font-medium">Audio engine</span>
        <span className="rounded bg-white/10 px-1.5 py-0.5 text-[11px] text-fg-dim">
          {engine === "mpv" ? "mpv (native)" : engine === "html" ? "Browser fallback" : "Starts with the first track"}
        </span>
      </div>
      <p className="mt-2 text-sm text-fg-dim">
        {engine === "html"
          ? "mpv wasn't found, so the built-in browser player is used. It can't play providers that need an authorization header. Run `npm run setup:mpv`."
          : "Playback runs through a bundled mpv process: accurate duration, seeking, and provider streams."}
      </p>
    </div>
  );
}

function GoogleAccountCard() {
  const [status, setStatus] = useState<{ connected: boolean; email: string | null; name: string | null; picture: string | null; expiresAt: number | null } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [message, setMessage] = useState<{ ok: boolean; text: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const [clientId, setClientId] = useState("");
  const [codeVerifier, setCodeVerifier] = useState<string | null>(null);
  const pollInterval = useRef<ReturnType<typeof setInterval> | null>(null);

  const loadStatus = useCallback(async () => {
    try {
      const s = await authApi.status();
      setStatus({ connected: s.connected, email: s.email, name: s.name, picture: s.picture, expiresAt: s.expiresAt });
      setError(null);
    } catch (e) {
      setError(errorMessage(e));
    }
  }, []);

  useEffect(() => {
    void loadStatus();
    pollInterval.current = setInterval(() => void loadStatus(), 5000);
    return () => {
      if (pollInterval.current) clearInterval(pollInterval.current);
    };
  }, [loadStatus]);

  const startConnect = async () => {
    setBusy(true);
    setError(null);
    setMessage(null);
    try {
      await authApi.setClientId(clientId.trim());
      const response = await authApi.connect();
      setCodeVerifier(response.codeVerifier);
      window.open(response.authUrl, "_blank");
      setMessage({ ok: true, text: "Google sign-in page opened. Complete it in your browser, then click 'I've signed in'." });
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const completeConnect = async () => {
    if (!codeVerifier) {
      setError("No sign-in session started. Click 'Connect Google Account' first.");
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await authApi.callback("", codeVerifier);
      setCodeVerifier(null);
      setMessage({ ok: true, text: "Google account connected." });
      await loadStatus();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const doDisconnect = async () => {
    setBusy(true);
    setError(null);
    try {
      await authApi.disconnect();
      setStatus({ connected: false, email: null, name: null, picture: null, expiresAt: null });
      setMessage({ ok: true, text: "Google account disconnected." });
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="mb-8 rounded-lg bg-elevated p-4">
      <div className="mb-3 flex items-center gap-3">
        <User className="h-5 w-5" />
        <span className="font-medium">Google Account</span>
      </div>
      {!status && <p className="text-sm text-fg-dim">Checking connection status…</p>}
      {status && !status.connected && (
        <>
          <div className="space-y-3">
            <div className="flex flex-col gap-2">
              <label className="text-xs text-fg-faint">Google OAuth client ID</label>
              <input
                type="text"
                value={clientId}
                onChange={(e) => setClientId(e.target.value)}
                placeholder="Leave empty to use NOCTANE_GOOGLE_CLIENT_ID env var"
                className="h-9 w-64 rounded-md bg-surface px-3 text-sm text-fg placeholder:text-fg-faint focus:outline-none focus:ring-1 focus:ring-accent"
              />
            </div>
            <div className="flex gap-2">
              <Button onClick={startConnect} disabled={busy} className="flex items-center gap-2"><LogIn className="h-4 w-4" />Connect Google Account</Button>
              {codeVerifier && <Button onClick={completeConnect} disabled={busy} variant="primary" className="flex items-center gap-2"><Check className="h-4 w-4" />I've signed in</Button>}
            </div>
          </div>
          <p className="mt-2 text-xs text-fg-faint">
            This signs you into Google for YouTube Data access. It does NOT enable YouTube Music playback through mpv and does not bypass YouTube's bot challenge.
          </p>
        </>
      )}
      {status?.connected && (
        <div className="space-y-3">
          <div className="flex items-center gap-3">
            {status.picture && <img src={status.picture} alt="" className="h-10 w-10 rounded-full" />}
            <div>
              <p className="font-medium">{status.name || status.email}</p>
              <p className="text-xs text-fg-faint">{status.email}</p>
            </div>
          </div>
          <Button onClick={doDisconnect} disabled={busy} variant="ghost" className="flex items-center gap-2"><LogOut className="h-4 w-4" />Disconnect</Button>
        </div>
      )}
      {error && <p className="mt-2 text-sm text-danger">{error}</p>}
      {message && <p className={cn("mt-2 text-sm", message.ok ? "text-fg-dim" : "text-danger")} role="status">{message.text}</p>}
      {busy && <p className="mt-2 flex items-center gap-2 text-sm text-fg-dim"><Loader2 className="h-4 w-4 animate-spin" /> Working…</p>}
    </div>
  );
}

function DiscordRichPresenceCard() {
  const [settings, setSettings] = useState<DiscordSettings>(DEFAULT_DISCORD_SETTINGS);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<{ ok: boolean; text: string } | null>(null);
  const [connected, setConnected] = useState(false);
  const track = usePlayerStore(currentTrack);
  const status = usePlayerStore((s) => s.status);
  const progress = useProgressStore();

  const refresh = useCallback(async () => {
    try {
      const loaded = await discordApi.getSettings();
      const next = { ...DEFAULT_DISCORD_SETTINGS, ...loaded };
      setSettings(next);
      setDiscordSettings(next);
      const status = await refreshConnectionStatus();
      setConnectionStatusText(status);
    } catch (e) {
      setMessage({ ok: false, text: errorMessage(e) });
    }
  }, []);

  useEffect(() => {
    void refresh();
    const interval = setInterval(async () => {
      const status = await refreshConnectionStatus();
      setConnectionStatusText(status);
    }, 5000);
    return () => clearInterval(interval);
  }, [refresh]);

  const setConnectionStatusText = (status: "connected" | "not_running" | "failed" | "disconnected") => {
    setConnectionStatusLabel(
      status === "connected" ? "Connected"
        : status === "not_running" ? "Discord not running"
        : status === "failed" ? "Connection failed"
        : "Disconnected"
    );
  };

  const [connectionStatusLabel, setConnectionStatusLabel] = useState<string>("Disconnected");

  const set = <K extends keyof DiscordSettings>(key: K, value: DiscordSettings[K]) => setSettings((s) => ({ ...s, [key]: value }));

  const save = async (applyPresence = true) => {
    setBusy(true);
    setMessage(null);
    try {
      const next = { ...settings };
      await discordApi.setSettings(next);
      setDiscordSettings(next);
      setSettings(next);
      if (!next.enabled) {
        await discordApi.clearPresence().catch(() => {});
        setConnectionStatusLabel("Disconnected");
      } else if (applyPresence) {
        await syncDiscordPresence(true);
        const status = await refreshConnectionStatus();
        setConnectionStatusText(status);
      }
      setMessage({ ok: true, text: next.enabled ? "Discord Rich Presence settings saved." : "Discord Rich Presence disabled and cleared." });
    } catch (e) {
      setMessage({ ok: false, text: errorMessage(e) });
    } finally {
      setBusy(false);
    }
  };

  const clearNow = async () => {
    setBusy(true);
    try {
      await discordApi.clearPresence();
      setConnected(false);
      setMessage({ ok: true, text: "Discord presence cleared." });
    } catch (e) {
      setMessage({ ok: false, text: errorMessage(e) });
    } finally {
      setBusy(false);
    }
  };

  const preview = (() => {
    if (!settings.enabled) return "Rich Presence is disabled.";
    if (settings.displayMode === "disabled") return "Display mode is disabled.";
    if (!track) return "No track is currently playing.";
    if (settings.hideLocalFiles && track.source.kind === "local") return "Local files are hidden from presence.";
    if (settings.hideYoutubeMusic && track.source.kind === "catalog" && track.source.provider === "youtubemusic") return "YouTube tracks are hidden from presence.";
    if (settings.displayMode === "minimal") return status === "paused" ? "Paused in Noctane" : "Listening in Noctane";
    if (settings.displayMode === "custom_text") return `${settings.customDetails || "Listening in Noctane"}${settings.customState ? ` — ${settings.customState}` : ""}`;
    const parts = [settings.showArtist ? track.artistName : null, settings.showAlbum ? track.albumTitle : null].filter(Boolean);
    return `${settings.showTitle ? track.title : "Listening in Noctane"}${parts.length ? ` — ${parts.join(" • ")}` : ""}`;
  })();

  return (
    <div className="mb-8 rounded-lg bg-elevated p-4">
      <div className="mb-3 flex items-center gap-3">
        <Disc3 className="h-5 w-5" />
        <span className="font-medium">Discord Rich Presence</span>
        <span className="ml-auto flex items-center gap-2 text-xs text-fg-faint">
          {settings.enabled ? "On" : "Off"}
          <Switch checked={settings.enabled} label={settings.enabled ? "Disable Discord Rich Presence" : "Enable Discord Rich Presence"} onChange={(on) => set("enabled", on)} />
        </span>
      </div>
      <p className="text-sm text-fg-dim">
        Shows what Noctane is playing in Discord using Noctane's shared Discord application. No client ID is needed —
        Noctane connects to the Discord desktop client automatically. Local file paths are never sent to Discord.
      </p>
      <div className="mt-4 grid gap-3 sm:grid-cols-2">
        <label className="flex flex-col gap-1 text-xs text-fg-faint sm:col-span-2">
          Connection status
          <span className={cn("mt-1 text-sm font-medium", connectionStatusLabel === "Connected" ? "text-accent" : connectionStatusLabel === "Discord not running" ? "text-fg-dim" : "text-danger")}>
            {connectionStatusLabel}
          </span>
        </label>
        <label className="flex flex-col gap-1 text-xs text-fg-faint">
          Display mode
          <select value={settings.displayMode} onChange={(e) => set("displayMode", e.target.value as DiscordSettings["displayMode"])} className="h-9 rounded-md bg-surface px-3 text-sm text-fg focus:outline-none focus:ring-1 focus:ring-accent">
            <option value="current_track">Current track</option>
            <option value="custom_text">Custom text</option>
            <option value="minimal">Minimal</option>
            <option value="disabled">Disabled</option>
          </select>
        </label>
        <div className="rounded-md bg-surface/60 p-3 text-xs text-fg-dim">
          <div className="mt-1">Current status: {status}</div>
          {track && <div className="mt-1 truncate">Current track: {track.title}{track.artistName ? ` — ${track.artistName}` : ""}</div>}
          {progress.durationMs > 0 && <div className="mt-1">Progress: {Math.floor(progress.positionMs / 1000)}s / {Math.floor(progress.durationMs / 1000)}s</div>}
        </div>
        <label className="flex flex-col gap-1 text-xs text-fg-faint">
          Custom details
          <input type="text" value={settings.customDetails} onChange={(e) => set("customDetails", e.target.value)} disabled={settings.displayMode !== "custom_text"} className="h-9 rounded-md bg-surface px-3 text-sm text-fg disabled:opacity-50 focus:outline-none focus:ring-1 focus:ring-accent" />
        </label>
        <label className="flex flex-col gap-1 text-xs text-fg-faint">
          Custom state
          <input type="text" value={settings.customState} onChange={(e) => set("customState", e.target.value)} disabled={settings.displayMode !== "custom_text"} className="h-9 rounded-md bg-surface px-3 text-sm text-fg disabled:opacity-50 focus:outline-none focus:ring-1 focus:ring-accent" />
        </label>
      </div>
      <div className="mt-4 grid gap-2 text-sm text-fg-dim sm:grid-cols-2">
        {([
          ["showTitle", "Show title"],
          ["showArtist", "Show artist"],
          ["showAlbum", "Show album"],
          ["showArtwork", "Show artwork (HTTPS URL only)"],
          ["showNoctaneLogo", "Show Noctane branding fallback"],
          ["showTimestamps", "Show timestamps while playing"],
          ["showStatus", "Show playing/paused status"],
          ["useAlbumArtwork", "Prefer album artwork when available"],
          ["hideLocalFiles", "Hide local files"],
          ["hideYoutubeMusic", "Hide YouTube tracks"],
        ] as const).map(([key, label]) => (
          <label key={key} className="flex items-center gap-2">
            <input type="checkbox" checked={settings[key]} onChange={(e) => set(key, e.target.checked)} />
            <span>{label}</span>
          </label>
        ))}
      </div>
      <div className="mt-4 rounded-md bg-surface/60 p-3">
        <div className="text-xs font-medium text-fg-faint">Preview</div>
        <div className="mt-1 text-sm text-fg">{preview}</div>
      </div>
      <div className="mt-4 flex flex-wrap items-center gap-2">
        <Button variant="primary" disabled={busy} onClick={() => void save(true)}><Save className="h-4 w-4" />Save and apply</Button>
        <Button disabled={busy} onClick={() => void save(false)}>Save</Button>
        <Button variant="ghost" disabled={busy} onClick={() => void clearNow()}>Clear presence</Button>
      </div>
      {busy && <p className="mt-2 flex items-center gap-2 text-sm text-fg-dim"><Loader2 className="h-4 w-4 animate-spin" /> Working…</p>}
      {message && <p className={cn("mt-2 text-sm", message.ok ? "text-fg-dim" : "text-danger")} role="status">{message.text}</p>}
    </div>
  );
}

function ArtworkDebugSection() {
  const [logPath, setLogPath] = useState<string | null>(null);
  const [message, setMessage] = useState<{ ok: boolean; text: string } | null>(null);

  const openLog = async () => {
    try {
      const path = await artworkLogOpen();
      setLogPath(path);
    } catch (e) {
      setMessage({ ok: false, text: errorMessage(e) });
    }
  };

  return (
    <div className="mb-8 rounded-lg bg-elevated p-4">
      <div className="mb-3 flex items-center gap-3">
        <FolderOpen className="h-5 w-5" />
        <span className="font-medium">Artwork Debug Log</span>
      </div>
      <p className="text-sm text-fg-dim">
        Writes artwork pipeline diagnostics to <code className="text-fg-faint">%APPDATA%\\com.noctane.musicplayer\\logs\\artwork-debug.log</code>.
        Click the button to open the log file in Notepad after browsing Home, Search, or playing a track.
      </p>
      <Button onClick={openLog} className="flex items-center gap-2">
        <FolderOpen className="h-4 w-4" /> Open Artwork Debug Log
      </Button>
      {logPath && <p className="mt-2 text-xs text-fg-faint">Log file: {logPath}</p>}
      {message && <p className={cn("mt-2 text-sm", message.ok ? "text-fg-dim" : "text-danger")} role="status">{message.text}</p>}
    </div>
  );
}

function ExportPlaybackDiagnostics() {
  const [exportPath, setExportPath] = useState<string | null>(null);
  const [message, setMessage] = useState<{ ok: boolean; text: string } | null>(null);

  const exportLog = async () => {
    try {
      const path = await perfLogExport();
      setExportPath(path);
    } catch (e) {
      setMessage({ ok: false, text: errorMessage(e) });
    }
  };

  return (
    <div className="mb-8 rounded-lg bg-elevated p-4">
      <div className="mb-3 flex items-center gap-3">
        <Download className="h-5 w-5" />
        <span className="font-medium">Export Playback Diagnostics</span>
      </div>
      <p className="text-sm text-fg-dim">
        Exports the playback diagnostic log to <code className="text-fg-faint">%APPDATA%\\com.noctane.musicplayer\\logs\\playback-diagnostics.txt</code>.
        This contains timing events for playback start, yt-dlp stream resolution, prefetch, and cache hits/misses.
        Share this file when reporting playback latency issues.
      </p>
      <Button onClick={exportLog} className="flex items-center gap-2">
        <Download className="h-4 w-4" /> Export Diagnostics
      </Button>
      {exportPath && <p className="mt-2 text-xs text-fg-faint">Exported to: {exportPath}</p>}
      {message && <p className={cn("mt-2 text-sm", message.ok ? "text-fg-dim" : "text-danger")} role="status">{message.text}</p>}
    </div>
  );
}

const BYTES_PER_GB = 1024 * 1024 * 1024;

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let i = 0;
  while (value >= 1024 && i < units.length - 1) {
    value /= 1024;
    i++;
  }
  const digits = i === 0 ? 0 : value >= 100 ? 0 : value >= 10 ? 1 : 2;
  return `${value.toFixed(digits).replace(/\.0+$/, "")} ${units[i]}`;
}

function formatLimit(status: { unlimited: boolean; limitBytes: number | null; defaultLimitBytes: number }): string {
  if (status.unlimited) return "Unlimited";
  const bytes = status.limitBytes ?? status.defaultLimitBytes;
  return formatBytes(bytes);
}

function limitInputFromStatus(status: { unlimited: boolean; limitBytes: number | null; defaultLimitBytes: number }): string {
  const bytes = status.unlimited ? status.defaultLimitBytes : (status.limitBytes ?? status.defaultLimitBytes);
  const gb = bytes / BYTES_PER_GB;
  const rounded = Math.round(gb * 100) / 100;
  return Number.isInteger(rounded) ? String(rounded) : rounded.toFixed(2).replace(/\.?0+$/, "");
}

function CacheSection() {
  const [status, setStatus] = useState<CacheStatus | null>(null);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState<null | "saveLimit" | "setUnlimited" | "clear" | "enforce">(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<{ ok: boolean; text: string } | null>(null);
  const [limitGb, setLimitGb] = useState("20");
  const [unlimited, setUnlimited] = useState(false);

  const syncForm = useCallback((s: CacheStatus) => {
    setStatus(s);
    setUnlimited(s.unlimited);
    setLimitGb(limitInputFromStatus(s));
  }, []);

  const loadStatus = useCallback(async (initial = false) => {
    if (initial) setLoading(true);
    try {
      const s = await cacheApi.getStatus();
      syncForm(s);
      setError(null);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      if (initial) setLoading(false);
    }
  }, [syncForm]);

  useEffect(() => {
    void loadStatus(true);
  }, [loadStatus]);

  const run = async <T,>(
    action: "saveLimit" | "setUnlimited" | "clear" | "enforce",
    job: () => Promise<T>,
    onSuccess: (result: T) => Promise<void> | void,
  ) => {
    if (busy) return;
    setBusy(action);
    setNotice(null);
    try {
      const result = await job();
      await onSuccess(result);
      setError(null);
    } catch (e) {
      setNotice({ ok: false, text: errorMessage(e) });
    } finally {
      setBusy(null);
    }
  };

  const applyLimit = async () => {
    if (busy) return;
    if (unlimited) {
      await run("setUnlimited", () => cacheApi.setUnlimited(), async () => {
        const enforced = await cacheApi.enforceLimit().catch(() => null);
        const refreshed = await cacheApi.getStatus();
        syncForm(refreshed);
        setNotice({ ok: true, text: enforced ? "Cache set to Unlimited. Size-based eviction is disabled." : "Cache set to Unlimited." });
      });
      return;
    }
    const gb = Number.parseFloat(limitGb);
    if (!Number.isFinite(gb) || gb <= 0) {
      setNotice({ ok: false, text: "Enter a finite cache limit greater than 0 GB, or enable Unlimited." });
      return;
    }
    const bytes = Math.max(1, Math.round(gb * BYTES_PER_GB));
    await run("saveLimit", () => cacheApi.setLimit(bytes), async () => {
      let enforced: EnforceCacheLimitResult | null = null;
      try {
        enforced = await cacheApi.enforceLimit();
      } catch {
        // Limit was saved; refresh status and report enforcement issue below if needed.
      }
      const refreshed = await cacheApi.getStatus();
      syncForm(refreshed);
      if (enforced && enforced.entriesEvicted > 0) {
        setNotice({ ok: true, text: `Cache limit set to ${formatBytes(bytes)}. Evicted ${enforced.entriesEvicted} eligible entr${enforced.entriesEvicted === 1 ? "y" : "ies"} (${formatBytes(enforced.bytesFreed)} freed).` });
      } else {
        setNotice({ ok: true, text: `Cache limit set to ${formatBytes(bytes)}.` });
      }
    });
  };

  const clearCache = async () => {
    if (busy) return;
    const confirmed = window.confirm(
      "Clear cached audio?\n\nEligible cached files will be removed. Files currently in use or protected will be skipped and not deleted.",
    );
    if (!confirmed) return;
    await run("clear", () => cacheApi.clear(), async (result: ClearCacheResult) => {
      const refreshed = await cacheApi.getStatus();
      syncForm(refreshed);
      const parts = [`Cleared ${result.entriesRemoved} entr${result.entriesRemoved === 1 ? "y" : "ies"} (${formatBytes(result.bytesRemoved)}).`];
      if (result.entriesProtected > 0) parts.push(`${result.entriesProtected} protected/in-use entr${result.entriesProtected === 1 ? "y was" : "ies were"} skipped.`);
      if (result.entriesFailed > 0) parts.push(`${result.entriesFailed} entr${result.entriesFailed === 1 ? "y" : "ies"} failed.`);
      setNotice({ ok: result.entriesFailed === 0, text: parts.join(" ") });
    });
  };

  const enforceLimit = async () => {
    if (busy) return;
    await run("enforce", () => cacheApi.enforceLimit(), async (result: EnforceCacheLimitResult) => {
      const refreshed = await cacheApi.getStatus();
      syncForm(refreshed);
      if (result.unlimited) {
        setNotice({ ok: true, text: "Unlimited mode: size-based eviction is disabled." });
      } else if (result.entriesEvicted > 0) {
        setNotice({ ok: true, text: `Evicted ${result.entriesEvicted} eligible entr${result.entriesEvicted === 1 ? "y" : "ies"} (${formatBytes(result.bytesFreed)} freed).` });
      } else {
        setNotice({ ok: true, text: "Cache is within the configured limit." });
      }
    });
  };

  const usageBytes = status?.usageBytes ?? 0;
  const defaultLimitBytes = status?.defaultLimitBytes ?? 20 * BYTES_PER_GB;
  const configuredLimitBytes = status?.unlimited ? null : (status?.limitBytes ?? defaultLimitBytes);
  const usageRatio = configuredLimitBytes && configuredLimitBytes > 0
    ? Math.min(1, usageBytes / configuredLimitBytes)
    : Math.min(1, usageBytes / Math.max(defaultLimitBytes, 1));
  const barWidth = status?.unlimited ? (usageBytes > 0 ? Math.max(0.08, Math.min(1, usageBytes / Math.max(defaultLimitBytes, 1))) : 0) : usageRatio;

  return (
    <div className="mb-8 rounded-lg bg-elevated p-4">
      <div className="mb-3 flex items-center gap-3">
        <Database className="h-5 w-5" />
        <span className="font-medium">Cache</span>
        {status && <span className="ml-auto text-xs text-fg-faint">{status.readyTrackCount} ready cached {status.readyTrackCount === 1 ? "track" : "tracks"}</span>}
      </div>
      <p className="mb-4 text-sm text-fg-dim">
        Persistent audio cache. Clearing removes only eligible cached files; files currently in use or protected are skipped.
      </p>

      {loading && !status && <p className="flex items-center gap-2 text-sm text-fg-dim"><Loader2 className="h-4 w-4 animate-spin" /> Loading cache status…</p>}

      {status && (
        <>
          <div className="space-y-2">
            <div className="flex flex-wrap items-baseline justify-between gap-2 text-sm">
              <span className="text-fg">
                {formatBytes(usageBytes)} used
                {status.unlimited ? <span className="text-fg-dim"> · Unlimited</span> : configuredLimitBytes ? <span className="text-fg-dim"> of {formatBytes(configuredLimitBytes)}</span> : null}
              </span>
              <span className="text-xs text-fg-faint">Limit: {formatLimit(status)} · Ready tracks: {status.readyTrackCount}</span>
            </div>
            <div className="h-2 w-full overflow-hidden rounded-full bg-white/10" aria-label="Cache usage">
              <div
                className={cn("h-2 rounded-full transition-all", status.unlimited ? "bg-accent/70" : "bg-accent")}
                style={{ width: `${Math.max(0, Math.min(1, barWidth)) * 100}%` }}
              />
            </div>
          </div>

          <div className="mt-4 flex flex-wrap items-end gap-3">
            <label className={cn("flex flex-col gap-1 text-xs text-fg-faint", unlimited && "opacity-60")}>
              Cache limit (GB)
              <input
                type="number"
                min="0.1"
                step="0.1"
                inputMode="decimal"
                value={limitGb}
                onChange={(e) => setLimitGb(e.target.value)}
                disabled={busy !== null || unlimited}
                className="h-9 w-32 rounded-md bg-surface px-3 text-sm text-fg focus:outline-none focus:ring-1 focus:ring-accent disabled:cursor-not-allowed disabled:opacity-50"
              />
            </label>
            <label className="flex h-9 items-center gap-2 text-sm text-fg-dim">
              <input
                type="checkbox"
                checked={unlimited}
                disabled={busy !== null}
                onChange={(e) => setUnlimited(e.target.checked)}
              />
              Unlimited
            </label>
            <Button variant="primary" disabled={busy !== null} onClick={() => void applyLimit()}>
              {busy === "saveLimit" || busy === "setUnlimited" ? <Loader2 className="h-4 w-4 animate-spin" /> : <Save className="h-4 w-4" />}
              Apply limit
            </Button>
          </div>

          <div className="mt-3 flex flex-wrap items-center gap-2">
            <Button variant="ghost" disabled={busy !== null} onClick={() => void enforceLimit()}>
              {busy === "enforce" ? <Loader2 className="h-4 w-4 animate-spin" /> : <Database className="h-4 w-4" />}
              Enforce limit
            </Button>
            <Button disabled={busy !== null} onClick={() => void clearCache()}>
              {busy === "clear" ? <Loader2 className="h-4 w-4 animate-spin" /> : <Trash2 className="h-4 w-4" />}
              Clear cache
            </Button>
          </div>
        </>
      )}

      {busy && <p className="mt-3 flex items-center gap-2 text-sm text-fg-dim"><Loader2 className="h-4 w-4 animate-spin" /> Working…</p>}
      {error && <p className="mt-3 text-sm text-danger" role="status">Cache status error: {error}</p>}
      {notice && <p className={cn("mt-3 text-sm", notice.ok ? "text-fg-dim" : "text-danger")} role="status">{notice.text}</p>}
    </div>
  );
}

const SETTING_TABS: { id: string; label: string; icon: typeof Music }[] = [
  { id: "account", label: "Account", icon: User },
  { id: "general", label: "General", icon: Zap },
  { id: "appearance", label: "Appearance", icon: Zap },
  { id: "background", label: "Background", icon: Music },
  { id: "playback", label: "Playback", icon: Music },
  { id: "library", label: "Library", icon: Music },
  { id: "storage", label: "Storage & Cache", icon: Database },
  { id: "sources", label: "Sources", icon: PlugZap },
  { id: "notifications", label: "Notifications", icon: Music },
  { id: "shortcuts", label: "Shortcuts", icon: Music },
  { id: "privacy", label: "Privacy", icon: Music },
  { id: "advanced", label: "Advanced", icon: Settings },
  { id: "about", label: "About", icon: Music },
];

function stubPanel(title: string, description: string, children: React.ReactNode) {
  return (
    <GlassPanel strong className="p-6 space-y-4">
      <div>
        <h3 className="text-lg font-bold text-fg">{title}</h3>
        <p className="text-sm text-fg-faint">{description}</p>
      </div>
      {children}
    </GlassPanel>
  );
}

function unavailable(text: string) {
  return <span className="max-w-[58%] text-right text-sm leading-5 text-fg-dim">Unavailable: {text}</span>;
}

function SettingRow({ title, detail, children }: { title: string; detail?: string; children?: React.ReactNode }) {
  return <div className="flex min-h-14 items-center justify-between gap-5 border-b border-white/10 py-3 last:border-0"><div><p className="font-medium">{title}</p>{detail && <p className="mt-1 text-xs text-fg-faint">{detail}</p>}</div>{children}</div>;
}

function AccountPanel() {
  const user = useAuthStore((s) => s.user);
  const status = useAuthStore((s) => s.session_status);
  return <GlassPanel strong className="space-y-5 p-5">
    <section className="rounded-xl bg-elevated p-4">
      <div className="flex flex-wrap items-center gap-4"><div className="flex h-14 w-14 items-center justify-center rounded-full bg-accent/20 text-accent"><User /></div><div className="min-w-0 flex-1"><p className="text-lg font-bold">{user?.name || "Local listener"}</p><p className="truncate text-sm text-fg-faint">{user ? `@${user.userId} · ${user.email}` : `Account status: ${status}`}</p></div><Button onClick={() => user ? navigate({ page: "profile", id: user.userId }) : navigate({ page: "auth" })}>{user ? "View profile" : "Sign in"}</Button></div>
    </section>
    <section className="rounded-xl bg-elevated px-4"><h3 className="pt-3 font-semibold">Sign-in</h3><SettingRow title="Username" detail={user ? `@${user.userId}` : "Not signed in"}>{unavailable("profile username editing needs a Supabase profile update endpoint.")}</SettingRow><SettingRow title="Email" detail={user?.email ?? "No account email"}>{unavailable("email changes need a verified Supabase account-management flow.")}</SettingRow><SettingRow title="Password">{unavailable("password updates need a verified account-management flow.")}</SettingRow></section>
    <GoogleAccountCard />
    <section className="rounded-xl bg-elevated p-4"><h3 className="mb-2 font-semibold">Devices</h3>{unavailable("there is no trusted-device/session listing or remote sign-out endpoint in the current Supabase integration.")}</section>
    <section className="rounded-xl bg-elevated p-4"><h3 className="mb-2 font-semibold">Account deletion</h3>{unavailable("permanent account deletion requires a server-side Supabase administrative endpoint and confirmation flow.")}</section>
  </GlassPanel>;
}

function GeneralPanel() {
  return stubPanel("General", "Language, startup and window behaviour.", <div className="space-y-4">
    <section className="rounded-xl bg-elevated px-4"><h3 className="pt-3 font-semibold">Language & region</h3><SettingRow title="Language" detail="The interface currently ships in English."><select disabled className="rounded-lg bg-surface px-3 py-2 text-fg"><option>English</option></select></SettingRow><SettingRow title="Decimal mark" detail="Ratings and numbers currently use the system locale.">{unavailable("locale-aware number formatting is not wired to app preferences.")}</SettingRow></section>
    <section className="rounded-xl bg-elevated px-4"><h3 className="pt-3 font-semibold">Startup</h3><SettingRow title="Launch when I sign in">{unavailable("Windows startup registration requires an autostart plugin and OS lifecycle wiring.")}</SettingRow><SettingRow title="Start minimised">{unavailable("startup arguments and window visibility restoration are not implemented.")}</SettingRow><SettingRow title="Open on" detail="The app currently starts on Home.">{unavailable("saved startup routing is not implemented.")}</SettingRow></section>
    <section className="rounded-xl bg-elevated px-4"><h3 className="pt-3 font-semibold">Window</h3><SettingRow title="Show tray icon">{unavailable("the Tauri tray plugin and tray menu are not configured.")}</SettingRow><SettingRow title="When I close the window">{unavailable("close-to-tray and quit lifecycle handling are not configured.")}</SettingRow></section>
    <section className="rounded-xl bg-elevated px-4"><h3 className="pt-3 font-semibold">Updates</h3><SettingRow title="Update automatically">{unavailable("no Tauri updater plugin, signed update endpoint, or release channel is configured.")}</SettingRow></section>
  </div>);
}

function AppearancePanel() {
  const accent = useSettingsStore((s) => selectionAccent(s.accent).color);
  const density = useSettingsStore((s) => s.density);
  const ambientGlow = useSettingsStore((s) => s.ambientGlow);
  const reduceMotion = useSettingsStore((s) => s.reduceMotion);
  const glassBlur = useSettingsStore((s) => s.glassBlur);
  const glassOpacity = useSettingsStore((s) => s.glassOpacity);
  const set = useSettingsStore((s) => s.setPreference);
  return <GlassPanel strong className="space-y-5 p-5">
    <section className="rounded-xl bg-elevated p-4"><h3 className="font-semibold">Theme</h3><SettingRow title="Accent colour" detail="Color for selection markers. Buttons and focus outlines use the shared palette."><div className="flex gap-2">{selectionAccents.map(({ color, label }) => <button key={color} type="button" aria-label={`${label} accent`} title={label} aria-pressed={accent === color} onClick={() => set("accent", color)} className={cn("h-7 w-7 rounded-full", accent === color && "ring-2 ring-fg ring-offset-2 ring-offset-elevated")} style={{ backgroundColor: color }} />)}</div></SettingRow></section>
    <section className="rounded-xl bg-elevated px-4"><h3 className="pt-3 font-semibold">Interface</h3><SettingRow title="Density" detail="Scales interface text and spacing."><select aria-label="Density" value={density} onChange={(e) => set("density", e.target.value as "comfortable" | "compact")} className="rounded-lg bg-surface px-3 py-2 text-fg"><option value="comfortable">Comfortable</option><option value="compact">Compact</option></select></SettingRow><SettingRow title="Interface sounds" detail="Click and navigation sounds">{unavailable("the app has no UI sound effects or audio setting service.")}</SettingRow><SettingRow title="Ambient glow" detail="Show the animated background canvas."><Switch checked={ambientGlow} label="Ambient glow" onChange={(v) => set("ambientGlow", v)} /></SettingRow><SettingRow title="Reduce motion" detail="Reduce motion throughout the interface."><Switch checked={reduceMotion} label="Reduce motion" onChange={(v) => set("reduceMotion", v)} /></SettingRow></section>
    <section className="rounded-xl bg-elevated px-4"><h3 className="pt-3 font-semibold">Dialog effects</h3><SettingRow title="Glass blur" detail={`${glassBlur} px`}><input aria-label="Glass blur" type="range" min="0" max="50" value={glassBlur} onChange={(e) => set("glassBlur", Number(e.target.value))} /></SettingRow><SettingRow title="Glass opacity" detail={`${glassOpacity}%`}><input aria-label="Glass opacity" type="range" min="2" max="30" value={glassOpacity} onChange={(e) => set("glassOpacity", Number(e.target.value))} /></SettingRow></section>
  </GlassPanel>;
}

function PlaybackPanel() {
  const volume = usePlayerStore((s) => s.volume);
  const setVolume = usePlayerStore((s) => s.setVolume);
  const engine = usePlayerStore((s) => s.engine);
  return <GlassPanel strong className="space-y-4 p-5"><AudioEngineRow /><section className="rounded-xl bg-elevated px-4"><h3 className="pt-3 font-semibold">Playback</h3><SettingRow title="Output volume" detail="Controls the active playback engine."><input aria-label="Output volume" type="range" min="0" max="1" step="0.01" value={volume} onChange={(e) => setVolume(Number(e.target.value))} /></SettingRow></section><section className="rounded-xl bg-elevated px-4"><h3 className="pt-3 font-semibold">Playback processing</h3>{["Gapless playback", "Crossfade", "Normalize volume", "Skip silence", "Autoplay similar music", "Output device", "Streaming and download quality", "Equalizer"].map((label) => <SettingRow key={label} title={label}>{unavailable(`the ${engine === "mpv" ? "mpv engine integration" : "browser fallback"} exposes no app-level API for this control.`)}</SettingRow>)}</section></GlassPanel>;
}

function LibraryPanel() {
  const [folders, setFolders] = useState<string[]>(() => { try { return JSON.parse(localStorage.getItem("noctane.library-folders") ?? "[]") as string[]; } catch { return []; } });
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [progress, setProgress] = useState<{ processed: number; total: number; currentPath: string } | null>(null);
  const refresh = useLibraryStore((s) => s.refresh);
  useEffect(() => { let off: (() => void) | undefined; void onScanProgress((p) => setProgress(p)).then((unlisten) => { off = unlisten; }); return () => off?.(); }, []);
  const saveFolders = (next: string[]) => { setFolders(next); try { localStorage.setItem("noctane.library-folders", JSON.stringify(next)); } catch { setMessage("Could not save folder list in this WebView storage."); } };
  const scan = async (paths: string[]) => {
    if (!paths.length || busy) return;
    setBusy(true); setProgress(null); setMessage("Scanning selected folders…");
    try { const report = await libraryApi.importPaths(paths); await refresh(); setMessage(`Scan finished: ${report.added} added, ${report.skipped} unchanged, ${report.failed.length} failed.`); }
    catch (e) { setMessage(`Scan failed: ${errorMessage(e)}`); }
    finally { setBusy(false); setProgress(null); }
  };
  const addFolders = async () => { try { const paths = await pickMusicFolders(); if (!paths.length) return; const next = [...new Set([...folders, ...paths])]; saveFolders(next); await scan(paths); } catch (e) { setMessage(`Folder selection failed: ${errorMessage(e)}`); } };
  return stubPanel("Library", "Import music into the local SQLite library.", <div className="space-y-4">
    <section className="rounded-xl bg-elevated p-4"><div className="flex items-center justify-between gap-3"><h3 className="font-semibold">Music folders</h3><Button disabled={busy} onClick={() => void addFolders()}><FolderOpen className="h-4 w-4" />Add folder</Button></div><p className="my-2 text-xs text-fg-faint">Folders are rescanned only when you choose Add folder or Rescan. Background watching is not implemented; the selected folder list is stored in this WebView.</p>{folders.length ? <ul className="divide-y divide-white/10">{folders.map((folder) => <li key={folder} className="flex items-center gap-3 py-3"><span className="min-w-0 flex-1 truncate text-sm">{folder}</span><Button disabled={busy} onClick={() => void scan([folder])}>Rescan</Button><Button disabled={busy} variant="ghost" onClick={() => saveFolders(folders.filter((p) => p !== folder))}>Remove</Button></li>)}</ul> : <p className="py-3 text-sm text-fg-faint">No folders selected.</p>}{folders.length > 1 && <Button disabled={busy} onClick={() => void scan(folders)}><RefreshCw className="h-4 w-4" />Rescan all</Button>}{progress && <p className="mt-2 truncate text-xs text-fg-faint">{progress.processed}/{progress.total}: {progress.currentPath}</p>}{message && <p className="mt-2 text-sm text-fg-dim" role="status">{message}</p>}</section>
    <section className="rounded-xl bg-elevated p-4"><h3 className="font-semibold">Organisation</h3><p className="mt-2 text-sm text-fg-faint">The local library currently uses the existing track and album ordering in its views. Per-preference grouping and sorting are not yet supported by the library store.</p></section>
  </div>);
}

function NotificationsPanel() {
  return stubPanel("Notifications", "Choose what Noctane tells you about.", <section className="rounded-xl bg-elevated px-4">{["Track change notifications", "New releases", "Playlist updates", "Product news and tips", "Do not disturb when fullscreen"].map((label) => <SettingRow key={label} title={label}>{unavailable("Tauri has no notification plugin or notification delivery service configured.")}</SettingRow>)}</section>);
}

function ShortcutsPanel() {
  return stubPanel("Shortcuts", "Keyboard and media keys.", <><section className="rounded-xl bg-elevated px-4"><SettingRow title="Jump to anything"><kbd className="rounded bg-white/10 px-2 py-1">Ctrl K</kbd></SettingRow><SettingRow title="Play / pause, next and previous">Use the controls in the player bar.</SettingRow><SettingRow title="Track menu">Right-click a supported track row.</SettingRow></section><section className="rounded-xl bg-elevated px-4"><SettingRow title="Use media keys">{unavailable("OS media-key registration is not configured.")}</SettingRow><SettingRow title="Global shortcuts">{unavailable("Tauri global-shortcut plugin is not configured.")}</SettingRow></section></>);
}

function PrivacyPanel() {
  const [message, setMessage] = useState("");
  const exportSettings = async () => {
    try { const state = useSettingsStore.getState(); const { setPreference: _set, resetPreferences: _reset, saveCurrentLook: _save, applyLook: _apply, ...preferences } = state; await navigator.clipboard.writeText(JSON.stringify(preferences, null, 2)); setMessage("Appearance settings copied to the clipboard."); }
    catch (e) { setMessage(`Could not copy settings: ${errorMessage(e)}`); }
  };
  return stubPanel("Privacy", "Control what you share.", <><section className="rounded-xl bg-elevated px-4">{["Share what I’m listening to", "Private session", "Public profile", "Send anonymous usage data"].map((label) => <SettingRow key={label} title={label}>{unavailable("there is no listening-history, public-profile privacy, or analytics preference endpoint to enforce this choice.")}</SettingRow>)}</section><section className="rounded-xl bg-elevated px-4"><SettingRow title="Clear listening history" detail="No listening-history store exists in this build.">{unavailable("there is no listening history data to clear.")}</SettingRow><SettingRow title="Export my settings" detail="Copies this device’s persisted appearance preferences; excludes credentials and account data."><Button onClick={() => void exportSettings()}><Download className="h-4 w-4" />Copy export</Button></SettingRow></section>{message && <p className="text-sm text-fg-dim" role="status">{message}</p>}</>);
}

function AboutPanel() {
  return stubPanel("About", "Version and credits.", <><div className="flex items-center gap-4 rounded-xl bg-elevated p-4"><div className="flex h-12 w-12 items-center justify-center rounded-3xl bg-accent/10 text-accent"><Music className="h-6 w-6" /></div><div><div className="font-bold">Noctane</div><div className="text-xs text-fg-faint">Version 0.1.0 · Desktop build</div></div></div><section className="rounded-xl bg-elevated px-4"><SettingRow title="Check for updates">{unavailable("a signed Tauri updater and release endpoint are not configured.")}</SettingRow><SettingRow title="Terms of Service">{unavailable("the project does not define a published Terms of Service URL.")}</SettingRow><SettingRow title="Open-source licenses">{unavailable("a bundled license inventory page has not been generated.")}</SettingRow></section><div className="rounded-xl bg-elevated p-4"><h3 className="mb-2 font-semibold">Built with</h3><p className="text-sm text-fg-faint">Tauri 2, React 18, TypeScript, Rust, SQLite, and the mpv playback engine.</p></div></>);
}

function AdvancedPanel() {
  const resetPreferences = useSettingsStore((s) => s.resetPreferences);
  return <GlassPanel strong className="space-y-5 p-5">
    <section className="rounded-xl bg-elevated px-4"><h3 className="pt-3 font-semibold">Performance</h3>{["Hardware acceleration", "Audio buffer", "Exclusive mode", "Performance overlay"].map((label) => <SettingRow key={label} title={label}>{unavailable("this build has no corresponding Tauri or audio-engine setting API.")}</SettingRow>)}</section>
    <section className="rounded-xl bg-elevated px-4"><h3 className="pt-3 font-semibold">Developer</h3><SettingRow title="Developer mode">{unavailable("developer flags are build-time only.")}</SettingRow><SettingRow title="Log level">{unavailable("the current file loggers do not expose a configurable level.")}</SettingRow></section>
    <section className="rounded-xl bg-elevated p-4"><div className="flex flex-wrap items-center justify-between gap-3"><div><h3 className="font-semibold">Reset appearance and background</h3><p className="mt-1 text-xs text-fg-faint">Restores the preferences this build currently persists. Cache limits and account data are unchanged.</p></div><Button variant="ghost" onClick={() => resetPreferences()}><RotateCcw className="h-4 w-4" />Reset</Button></div></section>
    <ArtworkDebugSection />
    <ExportPlaybackDiagnostics />
    <DiscordRichPresenceCard />
  </GlassPanel>;
}

function StoragePanel() {
  return <div className="space-y-4"><CacheSection /><ArtworkCacheSection /></div>;
}

const PANELS: Record<string, () => JSX.Element> = {
  account: AccountPanel,
  general: GeneralPanel,
  appearance: AppearancePanel,
  background: () => <BackgroundStudio />,
  playback: PlaybackPanel,
  library: LibraryPanel,
  storage: StoragePanel,
  sources: () => <div className="space-y-3"><ArtworkCacheSection /></div>,
  notifications: NotificationsPanel,
  shortcuts: ShortcutsPanel,
  privacy: PrivacyPanel,
  advanced: AdvancedPanel,
  about: AboutPanel,
};

export function SettingsView() {
  const [providers, setProviders] = useState<ProviderInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [activeTab, setActiveTab] = useState<string>("account");
  const [tabQuery, setTabQuery] = useState("");

  const load = useCallback(() => {
    catalogApi
      .providers()
      .then((list) => {
        setProviders(list);
        setError(null);
      })
      .catch((e) => setError(errorMessage(e)));
  }, []);
  useEffect(load, [load]);

  const Panel = PANELS[activeTab];
  const activeLabel = SETTING_TABS.find((tab) => tab.id === activeTab)?.label ?? "Settings";
  const visibleTabs = SETTING_TABS.filter((tab) => tab.label.toLowerCase().includes(tabQuery.trim().toLowerCase()));

  return (
    <div className="lovable-settings flex h-full flex-col gap-4 overflow-hidden bg-transparent p-3 text-fg">
      <h1 className="px-1 text-3xl font-bold tracking-tight">Settings</h1>
      <div className="flex min-h-0 flex-1 gap-4 overflow-hidden">
        {/* Settings category navigation */}
        <GlassPanel strong className="w-64 shrink-0 overflow-y-auto p-3">
          <div className="flex flex-col gap-3">
            <label className="relative block">
              <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-fg-faint" />
              <input
                type="search"
                value={tabQuery}
                onChange={(event) => setTabQuery(event.target.value)}
                placeholder="Search settings"
                aria-label="Search settings"
                className="h-10 w-full rounded-full border border-white/10 bg-surface/70 pl-9 pr-3 text-sm text-fg placeholder:text-fg-faint focus:outline-none focus:ring-1 focus:ring-accent"
              />
            </label>
            <nav className="flex flex-col gap-1" aria-label="Settings">
              {visibleTabs.map(({ id, label, icon: Icon }) => {
                const isActive = activeTab === id;
                return (
                  <button
                    key={id}
                    type="button"
                    onClick={() => setActiveTab(id)}
                    aria-current={isActive ? "page" : undefined}
                    className={cn(
                      "flex items-center gap-3 rounded-lg px-3 py-2.5 text-left transition-colors",
                      isActive
                        ? "border border-white/10 bg-white/10 text-fg"
                        : "border border-transparent text-fg-dim hover:bg-white/5 hover:text-fg",
                    )}
                  >
                    <Icon className="h-4 w-4 shrink-0 opacity-70" />
                    <span className="flex-1 min-w-0 truncate">{label}</span>
                  </button>
                );
              })}
              {visibleTabs.length === 0 && <p className="px-3 py-4 text-sm text-fg-faint">No settings found.</p>}
            </nav>
          </div>
        </GlassPanel>

        {/* Content area */}
        <div className="min-h-0 flex-1 overflow-y-auto px-1 py-2">
          {error && <p className="mb-4 text-danger">Couldn't read settings: {error}</p>}
          {!providers && !error && activeTab === "sources" && <p className="text-fg-dim">Loading…</p>}
          <div className="max-w-5xl space-y-4">
            <header>
              <h2 className="text-2xl font-bold tracking-tight">{activeLabel}</h2>
              {activeTab === "account" && <p className="mt-1 text-sm text-fg-dim">Your profile, sign-in and devices.</p>}
            </header>
            {activeTab === "sources" && providers && (
              <>
                <p className="mb-4 text-sm text-fg-dim">
                  Each provider is used only as far as its own terms allow. A provider that needs credentials stays off until
                  they are verified, and nothing is substituted in its place. Credentials are saved in the Windows Credential
                  Manager by the app's backend and never reach the interface.
                </p>
                <ul className="flex flex-col gap-3">
                  {providers.map((p) => (
                    <ProviderCard key={p.id} provider={p} onChanged={load} />
                  ))}
                </ul>
                <section className="rounded-xl bg-elevated p-4">
                  <div className="flex items-center justify-between gap-4"><div><h3 className="font-semibold">Local files</h3><p className="mt-1 text-sm text-fg-faint">Imported files are indexed in the on-device SQLite library.</p></div><Button onClick={() => navigate({ page: "library" })}>Open library</Button></div>
                </section>
                <section className="rounded-xl bg-elevated p-4"><h3 className="font-semibold">Source behaviour</h3><p className="mt-2 text-sm text-fg-faint">The catalog currently uses the provider availability and deduplication rules built into the Rust service. User-selected source priority and a hide-duplicates preference are not exposed by the current API.</p><p className="mt-2 text-xs text-fg-faint">Audius and Internet Archive integrations shown by the HTML prototype are not registered providers in this build.</p></section>
              </>
            )}
            {activeTab !== "sources" && Panel && <Panel />}
          </div>
        </div>
      </div>
    </div>
  );
}
