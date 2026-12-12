import type { ReactNode } from "react";
import { Artwork } from "./Artwork";

const DETAIL_LABELS = { artist: "Artist", album: "Album", playlist: "Playlist", liked: null };

export function MusicDetailHeader({ kind, title, src, path, cover, metadata, actions, notes }: {
  kind: keyof typeof DETAIL_LABELS;
  title: string;
  src?: string | null;
  path?: string | null;
  cover?: ReactNode;
  metadata: ReactNode;
  actions?: ReactNode;
  notes?: ReactNode;
}) {
  return (
    <header className="music-detail" data-kind={kind}>
      {cover ?? <Artwork kind={kind === "liked" ? "playlist" : kind} src={src} path={path} className="music-detail-cover" />}
      <div className="music-detail-copy">
        {DETAIL_LABELS[kind] && <p className="music-detail-kind">{DETAIL_LABELS[kind]}</p>}
        <h1>{title}</h1>
        <div className="music-detail-meta">{metadata}</div>
        {actions && <div className="music-detail-actions">{actions}</div>}
        {notes && <div className="music-detail-notes">{notes}</div>}
      </div>
    </header>
  );
}

export function MusicSection({ title, count, action, children, className }: {
  title: string;
  count?: number;
  action?: ReactNode;
  children: ReactNode;
  className?: string;
}) {
  return (
    <section className={className ? `music-section ${className}` : "music-section"}>
      <div className="music-section-heading">
        <h2>{title}{count !== undefined && <span>{count}</span>}</h2>
        {action}
      </div>
      {children}
    </section>
  );
}

export function MusicLoading({ label, detail }: { label: string; detail?: "artist" | "album" | "playlist" }) {
  return (
    <div className="music-loading" role="status" data-kind={detail}>
      <span className="sr-only">{label}</span>
      {detail && <div className="music-loading-hero" aria-hidden="true"><div /><span /></div>}
      <div className="music-loading-rows" aria-hidden="true"><span /><span /><span /></div>
    </div>
  );
}
