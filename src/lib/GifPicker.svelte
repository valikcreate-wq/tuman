<script lang="ts">
  // Поиск гифок через Tenor. Запрос делает ядро Тумана, ключ общий: его вписывает админ.
  import { invoke } from "@tauri-apps/api/core";
  import { onMount } from "svelte";

  type Gif = { id: string; preview: string; url: string; title: string };
  let { admin, onPick, onClose }: { admin: boolean; onPick: (url: string, name: string) => void; onClose: () => void } = $props();

  let noKey = $state(false);
  let keyDraft = $state("");
  let q = $state("");
  let gifs: Gif[] = $state([]);
  let err = $state("");
  let busy = $state(false);
  let timer: ReturnType<typeof setTimeout>;
  let seq = 0;

  async function search() {
    const my = ++seq;
    err = "";
    busy = true;
    try {
      const r = await invoke<Gif[]>("gif_search", { q });
      if (my !== seq) return; // пришёл ответ на старый запрос
      gifs = r;
      noKey = false;
      if (!r.length) err = q.trim() ? "Ничего не нашлось" : "";
    } catch (e) {
      if (my !== seq) return;
      const msg = String(e);
      if (msg.includes("NO_KEY")) noKey = true;
      else err = msg;
    } finally {
      if (my === seq) busy = false;
    }
  }

  function onInput() {
    clearTimeout(timer);
    timer = setTimeout(search, 350);
  }

  async function saveKey(e: SubmitEvent) {
    e.preventDefault();
    try {
      await invoke("set_gif_key", { key: keyDraft });
      keyDraft = "";
      search();
    } catch (er) {
      err = String(er);
    }
  }

  onMount(search);
</script>

<div class="bg" role="presentation" onclick={(e) => e.target === e.currentTarget && onClose()}>
  <div class="box glass">
    {#if noKey}
      {#if admin}
        <form onsubmit={saveKey}>
          <h3>Поиск гифок</h3>
          <p>Нужен бесплатный ключ Tenor (сервис гифок от Google): developers.google.com/tenor, кнопка «Get a key». Впиши его один раз, друзьям он придёт сам.</p>
          <input class="field" bind:value={keyDraft} placeholder="Ключ Tenor API" aria-label="Ключ Tenor API" />
          <button class="go" disabled={!keyDraft.trim()}>Сохранить ключ</button>
          {#if err}<p class="err">{err}</p>{/if}
        </form>
      {:else}
        <h3>Поиск гифок</h3>
        <p>Гифки заработают, когда админ впишет ключ Tenor. Ему достаточно открыть это окно у себя.</p>
      {/if}
    {:else}
      <!-- svelte-ignore a11y_autofocus -->
      <input class="field" bind:value={q} oninput={onInput} placeholder="Найти гифку" aria-label="Найти гифку" autofocus />
      {#if err}<p class="err">{err}</p>{/if}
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
</style>
