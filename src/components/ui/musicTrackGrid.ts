export function musicTrackGrid(columns: { index?: boolean; artist?: boolean; album?: boolean }, local = false, showDuration = true) {
  return [
    columns.index && "2rem",
    "minmax(0, 1fr)",
    columns.artist && "minmax(0, var(--track-artist-share, .45fr))",
    columns.album && "minmax(0, var(--track-album-share, .55fr))",
    local && "1rem",
    showDuration && "2.75rem",
    "var(--track-rating-width, 7.25rem)",
    "2rem",
  ].filter(Boolean).join(" ");
}
