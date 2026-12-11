import { createStore } from "solid-js/store";
import { extractAppErrorMessage, tauriApi } from "../api/tauri";
import type {
  CanonicalArtist,
  CanonicalTrack,
  ExternalArtist,
  LibraryIndexedEvent,
  LibrarySyncFinishedEvent,
  PlaylistDto,
  PlaylistItemDto,
  ProviderId,
  SearchResultDto,
  SyncQueueProgressEvent,
  TrackCandidateDto,
} from "../api/types";

export interface LibraryState {
  likedTracks: CanonicalTrack[];
  artists: CanonicalArtist[];
  playlists: PlaylistDto[];
  selectedPlaylistId: string | null;
  playlistItems: PlaylistItemDto[];
  searchResult: SearchResultDto;
  isLoading: boolean;
  isSyncing: boolean;
  lastIndexed: LibraryIndexedEvent | null;
  syncProgress: SyncQueueProgressEvent;
  error: string | null;
}

const [libraryState, setLibraryState] = createStore<LibraryState>({
  likedTracks: [],
  artists: [],
  playlists: [],
  selectedPlaylistId: null,
  playlistItems: [],
  searchResult: {
    localTracks: [],
    onlineTracks: [],
    artists: [],
    providerDiagnostics: [],
  },
  isLoading: false,
  isSyncing: false,
  lastIndexed: null,
  syncProgress: { pending: 0, processing: 0, failed: 0 },
  error: null,
});

export function clearLibraryError(): void {
  setLibraryState("error", null);
}

export async function loadInitialLibrary(): Promise<void> {
  setLibraryState("isLoading", true);
  setLibraryState("error", null);
  try {
    const [likedTracks, artists, playlists] = await Promise.all([
      tauriApi.getLikedTracks(10000, 0),
      tauriApi.getArtists(),
      tauriApi.listPlaylists(),
    ]);
    setLibraryState({ likedTracks, artists, playlists });
    const first = playlists[0];
    if (first && libraryState.selectedPlaylistId === null) {
      await selectPlaylist(first.id);
    }
  } catch (err) {
    setLibraryState(
      "error",
      extractAppErrorMessage(err, "Не удалось загрузить медиатеку"),
    );
  } finally {
    setLibraryState("isLoading", false);
  }
}

export async function syncLibrary(provider: ProviderId | null = null): Promise<void> {
  setLibraryState("isSyncing", true);
  setLibraryState("error", null);
  try {
    await tauriApi.syncLibrary(provider);
  } catch (err) {
    setLibraryState(
      "error",
      extractAppErrorMessage(err, "Не удалось запустить синхронизацию"),
    );
    setLibraryState("isSyncing", false);
  }
}

export async function applyLibraryIndexed(event: LibraryIndexedEvent): Promise<void> {
  setLibraryState("lastIndexed", event);
  try {
    const [likedTracks, artists] = await Promise.all([
      tauriApi.getLikedTracks(10000, 0),
      tauriApi.getArtists(),
    ]);
    setLibraryState({ likedTracks, artists });
  } catch {
    // Keep partial state if reload fails cleanly.
  }
}

export function applyLibrarySyncFinished(event: LibrarySyncFinishedEvent): void {
  setLibraryState("isSyncing", false);
  if (event.succeeded === 0 && event.failed > 0 && event.error) {
    setLibraryState("error", `Синхронизация завершилась с ошибкой: ${event.error}`);
  }
}

export async function applySyncQueueProgress(
  progress: SyncQueueProgressEvent,
): Promise<void> {
  setLibraryState("syncProgress", progress);
  try {
    const artists = await tauriApi.getArtists();
    setLibraryState("artists", artists);
  } catch {
    // Keep partial state.
  }
}

export async function toggleArtistLike(
  artistId: string,
  liked: boolean,
  syncAllProviders = true,
): Promise<CanonicalArtist | null> {
  try {
    const updated = await tauriApi.toggleArtistLike(
      artistId,
      liked,
      syncAllProviders,
    );
    setLibraryState("artists", (a) => a.id === updated.id, updated);
    return updated;
  } catch (err) {
    setLibraryState(
      "error",
      extractAppErrorMessage(err, "Не удалось лайкнуть артиста"),
    );
    return null;
  }
}

export async function linkArtistSource(
  artistId: string,
  provider: ProviderId,
  externalId: string,
): Promise<CanonicalArtist | null> {
  try {
    const updated = await tauriApi.linkArtistSource(
      artistId,
      provider,
      externalId,
    );
    setLibraryState("artists", (a) => a.id === updated.id, updated);
    return updated;
  } catch (err) {
    setLibraryState(
      "error",
      extractAppErrorMessage(err, "Не удалось привязать источник"),
    );
    return null;
  }
}

export async function searchArtistCandidates(
  provider: ProviderId,
  query: string,
): Promise<ExternalArtist[]> {
  return tauriApi.searchArtistCandidates(provider, query);
}

export async function runSyncQueue(): Promise<void> {
  try {
    const progress = await tauriApi.runSyncQueue();
    await applySyncQueueProgress(progress);
  } catch (err) {
    setLibraryState(
      "error",
      extractAppErrorMessage(err, "Не удалось обработать очередь синхронизации"),
    );
  }
}

export async function runSearch(query: string, includeOnline = false): Promise<void> {
  setLibraryState("isLoading", true);
  setLibraryState("error", null);
  try {
    const result = await tauriApi.searchLibrary(query, includeOnline);
    setLibraryState("searchResult", result);
  } catch (err) {
    setLibraryState(
      "error",
      extractAppErrorMessage(err, "Не удалось выполнить поиск"),
    );
  } finally {
    setLibraryState("isLoading", false);
  }
}

export async function toggleTrackLike(trackId: string, liked: boolean): Promise<void> {
  try {
    const updated = await tauriApi.toggleTrackLike(trackId, liked);
    setLibraryState("likedTracks", (prev) => {
      const others = prev.filter((t) => t.id !== updated.id);
      return updated.isLiked ? [updated, ...others] : others;
    });
    setLibraryState("searchResult", "localTracks", (t) => t.id === updated.id, "isLiked", updated.isLiked);
    setLibraryState("searchResult", "onlineTracks", (t) => t.id === updated.id, "isLiked", updated.isLiked);
    setLibraryState("playlistItems", (item) => item.track.id === updated.id, "track", updated);
  } catch (err) {
    setLibraryState(
      "error",
      extractAppErrorMessage(err, "Не удалось изменить лайк трека"),
    );
  }
}

export async function createHybridPlaylist(
  title: string,
  description: string | null,
): Promise<PlaylistDto | null> {
  const created = await tauriApi.createPlaylist(title, description);
  setLibraryState("playlists", (prev) => [created, ...prev]);
  await selectPlaylist(created.id);
  return created;
}

export async function selectPlaylist(playlistId: string | null): Promise<void> {
  setLibraryState("selectedPlaylistId", playlistId);
  if (!playlistId) {
    setLibraryState("playlistItems", []);
    return;
  }
  try {
    const items = await tauriApi.getPlaylistItems(playlistId);
    if (libraryState.selectedPlaylistId === playlistId) {
      setLibraryState("playlistItems", items);
    }
  } catch (err) {
    setLibraryState(
      "error",
      err instanceof Error ? err.message : "Не удалось загрузить треки плейлиста",
    );
  }
}

export async function addCanonicalTrackToPlaylist(
  playlistId: string,
  track: CanonicalTrack,
  preferredProvider?: ProviderId,
): Promise<PlaylistItemDto | null> {
  const chosenSource = preferredProvider
    ? (track.sources.find((s) => s.provider === preferredProvider) ?? track.sources[0])
    : track.sources[0];
  if (!chosenSource) {
    return null;
  }

  const candidate: TrackCandidateDto = {
    trackId: track.id,
    isrc: track.isrc,
    title: track.title,
    artistNames: track.artistNames,
    durationMs: track.durationMs,
    coverUrl: track.coverUrl,
    externalId: chosenSource.externalId,
    streamQuality: chosenSource.streamQuality,
    extraSources: track.sources,
  };

  const added = await tauriApi.addTrackToPlaylist(
    playlistId,
    candidate,
    chosenSource.provider,
  );
  setLibraryState(
    "playlists",
    (pl) => pl.id === playlistId,
    "itemCount",
    (count) => count + 1,
  );
  if (libraryState.selectedPlaylistId === playlistId) {
    await selectPlaylist(playlistId);
  }
  return added;
}

export async function removePlaylistItem(
  playlistId: string,
  itemId: string,
): Promise<void> {
  await tauriApi.removePlaylistItem(playlistId, itemId);
  const playlists = await tauriApi.listPlaylists();
  setLibraryState("playlists", playlists);
  if (libraryState.selectedPlaylistId === playlistId) {
    await selectPlaylist(playlistId);
  }
}

export async function reorderPlaylistItem(
  playlistId: string,
  itemId: string,
  newPosition: number,
): Promise<void> {
  await tauriApi.reorderPlaylistItem(playlistId, itemId, newPosition);
  if (libraryState.selectedPlaylistId === playlistId) {
    await selectPlaylist(playlistId);
  }
}

export async function exportPlaylistJson(playlistId: string): Promise<string> {
  return tauriApi.exportPlaylistJson(playlistId);
}

export async function importPlaylistJson(rawJson: string): Promise<PlaylistDto> {
  const created = await tauriApi.importPlaylistJson(rawJson);
  setLibraryState("playlists", (prev) => [created, ...prev]);
  await selectPlaylist(created.id);
  return created;
}

export { libraryState };
