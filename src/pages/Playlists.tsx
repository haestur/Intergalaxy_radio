import { createSignal, For, Show, type Component } from "solid-js";
import { createHybridPlaylist, libraryState } from "../stores/libraryStore";

export const PlaylistsPage: Component = () => {
  const [title, setTitle] = createSignal("");
  const [error, setError] = createSignal<string | null>(null);

  const handleCreate = async (event: SubmitEvent) => {
    event.preventDefault();
    const clean = title().trim();
    if (!clean) {
      setError("Введите название плейлиста");
      return;
    }
    setError(null);
    try {
      await createHybridPlaylist(clean, null);
      setTitle("");
    } catch (err) {
      setError(
        err instanceof Error ? err.message : "Не удалось создать плейлист",
      );
    }
  };

  return (
    <section class="flex flex-col gap-4">
      <header>
        <h1 class="text-xl font-semibold text-text-primary">
          Гибридные плейлисты
        </h1>
        <p class="text-sm text-text-secondary">
          Сквозные плейлисты с треками из разных платформ и автоматическим фоллбэком
        </p>
      </header>

      <form
        onSubmit={(e) => {
          void handleCreate(e);
        }}
        class="flex flex-col gap-2 sm:flex-row"
      >
        <input
          type="text"
          value={title()}
          onInput={(e) => setTitle(e.currentTarget.value)}
          placeholder="Название нового гибридного плейлиста..."
          class="min-h-11 flex-1 rounded-lg border border-border-subtle bg-bg-surface px-3.5 text-sm text-text-primary placeholder:text-text-secondary focus:border-accent-primary focus:outline-none"
        />
        <button
          type="submit"
          class="min-h-11 rounded-lg bg-accent-primary px-4 text-sm font-medium text-white transition-opacity hover:opacity-90"
        >
          Создать плейлист
        </button>
      </form>

      <Show when={error()}>
        {(msg) => <p class="text-xs text-rose-400">{msg()}</p>}
      </Show>

      <div class="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
        <For
          each={libraryState.playlists}
          fallback={
            <div class="col-span-full rounded-xl border border-border-subtle bg-bg-surface px-4 py-10 text-center text-sm text-text-secondary">
              Создайте первый гибридный плейлист выше.
            </div>
          }
        >
          {(playlist) => (
            <article class="flex flex-col justify-between gap-2 rounded-xl border border-border-subtle bg-bg-surface p-4 transition-colors hover:bg-bg-hover">
              <div>
                <h2 class="truncate text-base font-medium text-text-primary">
                  {playlist.title}
                </h2>
                <Show when={playlist.description}>
                  {(desc) => (
                    <p class="mt-1 line-clamp-2 text-xs text-text-secondary">
                      {desc()}
                    </p>
                  )}
                </Show>
              </div>
              <div class="font-mono text-xs text-text-secondary">
                {playlist.itemCount} треков
              </div>
            </article>
          )}
        </For>
      </div>
    </section>
  );
};
