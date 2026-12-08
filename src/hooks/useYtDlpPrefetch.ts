// Row-mount prefetch removed (F1.49): mount-driven prefetch flooded backend with unbounded
// requests and delayed useful warmups. Use targeted triggers instead:
// - hover on a track row (CatalogTrackRow -> requestYtDlpPrefetch(..., "background", "hover"))
// - next 1-2 queue tracks (playerStore.prefetchUpcomingYtmTracks, source "queue_next")
// - high-priority current track at play start (playerStore.startCurrent, source "high_priority_play")
export {};
