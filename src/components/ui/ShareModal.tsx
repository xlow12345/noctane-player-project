import { useRef } from "react";
import { Copy, Download, MessageCircle, Share2, X } from "lucide-react";
import { Artwork } from "@/components/ui/Artwork";
import { Button } from "@/components/ui/Button";
import { Modal } from "@/components/ui/Modal";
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

async function copyText(text: string): Promise<boolean> {
  try { await navigator.clipboard.writeText(text); return true; }
  catch { return false; }
}

async function asPng(source: string): Promise<Blob> {
  const image = new Image();
  // The preview can display cross-origin artwork, but copying its pixels requires CORS.
  image.crossOrigin = "anonymous";
  image.src = source;
  await image.decode();
  return new Promise((resolve, reject) => {
    const canvas = document.createElement("canvas");
    canvas.width = image.naturalWidth;
    canvas.height = image.naturalHeight;
    const context = canvas.getContext("2d");
    if (!context) { reject(new Error("Artwork could not be copied")); return; }
    context.drawImage(image, 0, 0);
    canvas.toBlob((blob) => {
      if (blob) resolve(blob);
      else reject(new Error("Artwork could not be encoded"));
    }, "image/png");
  });
}

export function ShareModal({ open, onClose, kind, id, title, sub, artworkUrl }: ShareModalProps) {
  const previewRef = useRef<HTMLDivElement>(null);
  if (!open) return null;
  const link = `https://noctane.app/${kind}s/${id}`;
  const displayKind = kind === "profile" ? "artist" : kind;
  const remoteArt = artworkUrl && /^https?:\/\//i.test(artworkUrl) ? artworkUrl : undefined;
  const localArt = remoteArt ? undefined : artworkUrl;

  async function handleCopyLink() {
    const ok = await copyText(link);
    toast(ok ? "Link copied to clipboard" : "Failed to copy link", ok ? "success" : "error");
  }
  async function handleCopyText() {
    const ok = await copyText(`I’m listening to “${title}” by ${sub ?? "Unknown Artist"} on Noctane\n${link}`);
    toast(ok ? "Text copied to clipboard" : "Failed to copy text", ok ? "success" : "error");
  }
  async function handleCopyImage() {
    const image = previewRef.current?.querySelector("img");
    if (!image?.complete || !image.naturalWidth) {
      toast("Artwork is still loading or unavailable", "info");
      return;
    }
    try {
      const png = asPng(image.currentSrc);
      // Start the clipboard write within the user's click, including on WebKit.
      void png.catch(() => undefined);
      await navigator.clipboard.write([new ClipboardItem({ "image/png": png })]);
      toast("Image copied to clipboard", "success");
    } catch { toast("Failed to copy image", "error"); }
  }

  return (
    <Modal label="Share" className="music-share-dialog" onClose={onClose} jumpThrough>
      {(dismiss) => <div className="share-dialog-body">
        <header className="app-dialog-heading">
          <h2>Share</h2>
          <button type="button" data-initial-focus aria-label="Close share dialog" className="app-icon-button" onClick={dismiss}><X size={19} aria-hidden="true" /></button>
        </header>
        <div className="share-preview" ref={previewRef}>
          <Artwork src={remoteArt} path={localArt} kind={displayKind} className="share-cover" />
          <div className="min-w-0"><h3>{title}</h3>{sub && <p>{sub}</p>}</div>
        </div>
        <div className="share-link-field">
          <input className="app-input" aria-label="Share link" value={link} readOnly />
          <Button variant="primary" onClick={handleCopyLink}><Copy size={16} aria-hidden="true" /> Copy link</Button>
        </div>
        <div className="flex flex-wrap gap-2">
          <Button onClick={handleCopyText}><MessageCircle size={16} aria-hidden="true" /> Copy text</Button>
          <Button disabled={!artworkUrl} onClick={handleCopyImage}><Download size={16} aria-hidden="true" /> Copy image</Button>
          <Button variant="ghost" onClick={() => toast("Posting to profile requires online account integration", "info")}><Share2 size={16} aria-hidden="true" /> Post to profile</Button>
        </div>
      </div>}
    </Modal>
  );
}
