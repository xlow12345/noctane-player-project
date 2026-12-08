import { useState } from "react";
import { ArrowLeft, Copy, Share2, MessageCircle, Download, Play, Music } from "lucide-react";
import { GlassPanel } from "@/components/ui/GlassPanel";
import { Artwork } from "@/components/ui/Artwork";
import { cn } from "@/utils/cn";
import { toast } from "@/services/toast";

export type ShareableKind = "track" | "album" | "artist" | "playlist" | "profile";

interface ShareModalProps {
  open: boolean;
  onClose: () => void;
  kind: ShareableKind;
  id: string;
  title: string;
  sub?: string;
  artworkUrl?: string | null;
}

interface ShareButtonProps {
  label: string;
  icon: React.ReactNode;
  onClick: () => void;
  primary?: boolean;
  disabled?: boolean;
}

async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

async function copyImage(dataUrl: string): Promise<boolean> {
  try {
    const response = await fetch(dataUrl);
    const blob = await response.blob();
    await navigator.clipboard.write([new ClipboardItem({ "image/png": blob })]);
    return true;
  } catch {
    return false;
  }
}

function ShareButton({ label, icon, onClick, primary = false, disabled = false }: ShareButtonProps) {
  return (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      className={cn(
        "flex items-center justify-center gap-2 rounded-xl px-4 py-2.5 text-sm font-medium transition-all duration-200",
        disabled ? "opacity-50 cursor-not-allowed" : primary
          ? "bg-accent text-accent-strong shadow-[0_0_20px_rgba(123,92,255,0.25)] hover:bg-accent-strong"
          : "bg-elevated text-fg hover:bg-white/5 hover:text-fg border border-transparent",
      )}
    >
      {icon}
      <span>{label}</span>
    </button>
  );
}

export function ShareModal({ open, onClose, kind, id, title, sub, artworkUrl }: ShareModalProps) {
  if (!open) return null;

  const handleCopyLink = async () => {
    const link = `https://noctane.app/${kind}s/${id}`;
    const ok = await copyText(link);
    toast(ok ? "Link copied to clipboard" : "Failed to copy link", ok ? "success" : "error");
  };

  const handleCopyText = async () => {
    const text = `I’m listening to “${title}” by ${sub ?? "Unknown Artist"} on Noctane\nhttps://noctane.app/${kind}s/${id}`;
    const ok = await copyText(text);
    toast(ok ? "Text copied to clipboard" : "Failed to copy text", ok ? "success" : "error");
  };

  const handleCopyImage = async () => {
    if (!artworkUrl) {
      toast("No artwork available to copy", "error");
      return;
    }
    const ok = await copyImage(artworkUrl);
    toast(ok ? "Image copied to clipboard" : "Failed to copy image", ok ? "success" : "error");
  };

  const handlePostToProfile = async () => {
    toast("Posting to profile requires online account integration", "info");
  };

  return (
    <div className="lovable-dialog fixed inset-0 z-50 flex items-center justify-center bg-black/60 backdrop-blur-sm">
      <GlassPanel strong className="w-full max-w-2xl p-6">
        <div className="flex flex-col items-center gap-4">
          <button
            type="button"
            onClick={onClose}
            className="absolute top-4 right-4 h-10 w-10 items-center justify-center rounded-full bg-white/10 hover:bg-white/15 transition-colors"
          >
            <ArrowLeft className="h-5 w-5" />
          </button>
          <div className="flex flex-col items-center gap-4">
            <h2 className="text-xl font-bold text-fg">Share</h2>
            <p className="text-sm text-fg-faint">Share this {kind} with your friends.</p>
          </div>

          {/* Share card preview */}
          <div className="mt-4 flex flex-col items-center gap-4">
            <div className="aspect-square w-64 h-64 rounded-xl bg-elevated overflow-hidden relative">
              {artworkUrl ? (
                <img src={artworkUrl} alt="" className="h-full w-full object-cover" />
              ) : (
                <div className="h-full w-full bg-white/5 flex items-center justify-center">
                  <Music className="h-8 w-8 text-fg-faint" />
                </div>
              )}
              <button
                type="button"
                className="absolute -bottom-3 -right-3 flex h-12 w-12 items-center justify-center rounded-full bg-accent text-accent-strong shadow-lg hover:bg-accent-strong transition-colors"
              >
                <Play className="h-6 w-6 fill-current" />
              </button>
            </div>
            <div className="text-center">
              <h3 className="font-bold text-fg truncate">{title}</h3>
              {sub && <p className="text-sm text-fg-faint truncate">{sub}</p>}
            </div>
          </div>

          {/* Share options */}
          <div className="mt-6 grid grid-cols-2 gap-2">
            <ShareButton label="Copy link" icon={<Copy className="h-4 w-4" />} onClick={handleCopyLink} />
            <ShareButton label="Copy text" icon={<MessageCircle className="h-4 w-4" />} onClick={handleCopyText} />
            <ShareButton label="Copy image" icon={<Download className="h-4 w-4" />} onClick={handleCopyImage} />
            <ShareButton label="Post to profile" icon={<Share2 className="h-4 w-4" />} primary onClick={handlePostToProfile} />
          </div>

          {/* Link field */}
          <div className="mt-4 flex items-center gap-2 rounded-lg bg-white/5 px-3 py-2">
            <input
              type="text"
              value={`https://noctane.app/${kind}s/${id}`}
              readOnly
              className="flex-1 bg-transparent text-xs text-fg outline-none"
            />
            <button
              type="button"
              className="rounded-lg p-1.5 text-fg-dim hover:bg-white/10 hover:text-fg transition-colors"
              aria-label="Copy link"
              onClick={handleCopyLink}
            >
              <Copy className="h-4 w-4" />
            </button>
          </div>

          {/* Send to friends */}
          <div className="mt-6">
            <div className="flex items-center gap-2 mb-3">
              <h4 className="text-sm font-semibold text-fg">Send to friends</h4>
            </div>
            <div className="flex gap-2 flex-wrap">
              {[
                { name: "Alex", avatar: null },
                { name: "Priya", avatar: null },
                { name: "Marcus", avatar: null },
                { name: "Zoe", avatar: null },
              ].map((friend) => (
                <button
                  key={friend.name}
                  type="button"
                  disabled
                  className="flex items-center gap-2 rounded-xl bg-white/10 px-3 py-2 text-fg-faint cursor-not-allowed"
                >
                  <img
                    src={friend.avatar || "/artwork-cache/blobs/placeholder.png"}
                    alt={friend.name}
                    className="h-8 w-8 rounded-full object-cover"
                  />
                  <span>{friend.name}</span>
                </button>
              ))}
            </div>
            <p className="mt-3 text-xs text-fg-faint">
              Sending to friends requires the online account backend. This is a UI-only preview.
            </p>
          </div>

          <div className="mt-4 flex justify-end">
            <button type="button" onClick={onClose} className="px-4 py-2 text-sm text-fg rounded-md hover:bg-white/10">
              Done
            </button>
          </div>
        </div>
      </GlassPanel>
    </div>
  );
}
