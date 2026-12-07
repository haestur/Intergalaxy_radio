import { createSignal, type Component } from "solid-js";
import { TrackTable } from "../components/TrackTable";
import { libraryState, runSearch } from "../stores/libraryStore";
import { playerState } from "../stores/playerStore";

export const SearchPage: Component = () => {
  const [query, setQuery] = createSignal("");

  const handleSubmit = async (event: SubmitEvent) => {
    event.preventDefault();
    await runSearch(query(), false);
  };

  return (
    <section class="flex flex-col gap-4">
      <header>
        <h1 class="text-xl font-semibold text-text-primary">
          Единый поиск
        </h1>
        <p class="text-sm text-text-secondary">
          Локальный индекс FTS5 и агрегированный поиск по подключенным платформам
        </p>
      </header>

      <form
        onSubmit={(e) => {
          void handleSubmit(e);
        }}
        class="flex gap-2"
      >
        <input
          type="search"
          value={query()}
          onInput={(e) => setQuery(e.currentTarget.value)}
          placeholder="Трек, артист или ISRC..."
          class="min-h-11 flex-1 rounded-lg border border-border-subtle bg-bg-surface px-3.5 text-sm text-text-primary placeholder:text-text-secondary focus:border-accent-primary focus:outline-none"
        />
        <button
          type="submit"
          class="min-h-11 rounded-lg bg-accent-primary px-5 text-sm font-medium text-white transition-opacity hover:opacity-90"
        >
          Найти
        </button>
      </form>

      <TrackTable
        tracks={libraryState.searchResult.localTracks}
        activeTrackId={playerState.currentTrack?.id ?? null}
        activeProvider={playerState.activeProvider}
        onPlayTrack={() => {}}
      />
    </section>
  );
};
