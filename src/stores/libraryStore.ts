import { createStore } from "solid-js/store";
import { tauriApi } from "../api/tauri";
import type {
  CanonicalArtist,
  CanonicalTrack,
  PlaylistDto,
  SearchResultDto,
} from "../api/types";

export interface LibraryState {
  likedTracks: CanonicalTrack[];
  artists: CanonicalArtist[];
  playlists: PlaylistDto[];
  searchResult: SearchResultDto;
  isLoading: boolean;
  error: string | null;
}

const [libraryState, setLibraryState] = createStore<LibraryState>({
  likedTracks: [],
  artists: [],
  playlists: [],
  searchResult: {
    localTracks: [],
    onlineTracks: [],
    artists: [],
    providerDiagnostics: [],
  },
  isLoading: false,
  error: null,
});

export async function loadInitialLibrary(): Promise<void> {
  setLibraryState("isLoading", true);
  setLibraryState("error", null);
  try {
    const [likedTracks, artists, playlists] = await Promise.all([
      tauriApi.getLikedTracks(100, 0),
      tauriApi.getArtists(),
      tauriApi.listPlaylists(),
    ]);
    setLibraryState({ likedTracks, artists, playlists });
  } catch (err) {
    setLibraryState(
      "error",
      err instanceof Error ? err.message : "Не удалось загрузить медиатеку",
    );
  } finally {
    setLibraryState("isLoading", false);
  }
}

export async function runSearch(query: string, includeOnline = false): Promise<void> {
  setLibraryState("isLoading", true);
  try {
    const result = await tauriApi.searchLibrary(query, includeOnline);
    setLibraryState("searchResult", result);
  } finally {
    setLibraryState("isLoading", false);
  }
}

export async function createHybridPlaylist(
  title: string,
  description: string | null,
): Promise<PlaylistDto | null> {
  const created = await tauriApi.createPlaylist(title, description);
  setLibraryState("playlists", (prev) => [created, ...prev]);
  return created;
}

export { libraryState };
