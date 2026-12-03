<script lang="ts">
  // Поиск гифок через Tenor (SPEC 3.4). Ключ бесплатный, хранится только у тебя.
  type Gif = { id: string; preview: string; url: string; title: string };
  let { onPick, onClose }: { onPick: (url: string, name: string) => void; onClose: () => void } = $props();

  let key = $state(localStorage.getItem("tuman-tenor-key") ?? "");
  let keyDraft = $state("");
  let q = $state("");
  let gifs: Gif[] = $state([]);
  let err = $state("");
  let busy = $state(false);
  let timer: ReturnType<typeof setTimeout>;

  async function search() {
    err = "";
    busy = true;
    try {
      const params = new URLSearchParams({
        key,
        client_key: "tuman",
        limit: "24",
        media_filter: "tinygif,gif",
        locale: "ru_RU",
        contentfilter: "medium",
      });
      const path = q.trim() ? "search" : "featured";
      if (q.trim()) params.set("q", q.trim());
      const r = await fetch(`https://tenor.googleapis.com/v2/${path}?${params}`);
      if (!r.ok) throw new Error(r.status === 400 || r.status === 403 ? "Tenor не принял ключ" : `Tenor ответил ${r.status}`);
      const data = await r.json();
      gifs = (data.results ?? []).map((g: any) => ({
        id: g.id,
        preview: g.media_formats?.tinygif?.url,
        url: g.media_formats?.gif?.url ?? g.media_formats?.tinygif?.url,
        title: g.content_description || "GIF",
      })).filter((g: Gif) => g.preview && g.url);
    } catch (e) {
      err = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
    }
  }

  function onInput() {
    clearTimeout(timer);
    timer = setTimeout(search, 400);
  }

  function saveKey(e: SubmitEvent) {
    e.preventDefault();
    key = keyDraft.trim();
    localStorage.setItem("tuman-tenor-key", key);
    search();
  }

  $effect(() => {
    if (key) search();
  });
</script>

<div class="bg" role="presentation" onclick={(e) => e.target === e.currentTarget && onClose()}>
  <div class="box glass">
    {#if !key}
      <form onsubmit={saveKey}>
        <h3>Поиск гифок</h3>
        <p>Для поиска нужен бесплатный ключ Tenor (это сервис гифок от Google). Получить: developers.google.com/tenor, кнопка «Get a key». Ключ хранится только у тебя.</p>
        <input class="field" bind:value={keyDraft} placeholder="Ключ Tenor API" aria-label="Ключ Tenor API" />
        <button class="go" disabled={!keyDraft.trim()}>Сохранить ключ</button>
      </form>
    {:else}
      <!-- svelte-ignore a11y_autofocus -->
      <input class="field" bind:value={q} oninput={onInput} placeholder="Найти гифку" aria-label="Найти гифку" autofocus />
      {#if err}<p class="err">{err} <button class="link" onclick={() => { key = ""; localStorage.removeItem("tuman-tenor-key"); }}>Сменить ключ</button></p>{/if}
      <div class="grid">
        {#each gifs as g (g.id)}
          <button class="cell" title={g.title} onclick={() => onPick(g.url, g.title)}>
            <img src={g.preview} alt={g.title} loading="lazy" />
          </button>
        {/each}
      </div>
      {#if busy}<p>Ищу...</p>{/if}
      <p class="small">Работает через Tenor</p>
    {/if}
  </div>
</div>

<style>
  .bg {
    position: absolute;
    inset: 0;
    z-index: 12;
    display: flex;
    align-items: flex-end;
    justify-content: flex-end;
    padding: 0 34px 96px;
  }
  .box {
    width: 420px;
    max-height: 480px;
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 16px;
    box-shadow: 0 20px 60px rgba(0, 0, 0, 0.35);
  }
  form {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  h3 {
    margin: 0;
  }
  p {
    margin: 0;
    font-size: 12px;
    line-height: 1.5;
    color: var(--muted);
  }
  .err {
    color: var(--danger);
  }
  .small {
    font-size: 10px;
    text-align: right;
  }
  .field {
    padding: 10px 12px;
    border-radius: 10px;
    border: 1px solid var(--line);
    background: var(--panel);
    color: var(--text);
    font-size: 14px;
    outline: none;
  }
  .go {
    height: 38px;
    border: 0;
    border-radius: 10px;
    background: var(--accent);
    color: var(--on-accent);
    font-weight: 700;
  }
  .go:disabled {
    opacity: 0.5;
  }
  .grid {
    flex: 1;
    overflow: auto;
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 6px;
  }
  .cell {
    padding: 0;
    border: 0;
    border-radius: 8px;
    overflow: hidden;
    background: var(--panel);
    aspect-ratio: 1;
  }
  .cell img {
    width: 100%;
    height: 100%;
    object-fit: cover;
    display: block;
  }
  .link {
    border: 0;
    background: none;
    color: var(--text);
    text-decoration: underline;
    padding: 0;
    font-size: 12px;
  }
</style>
