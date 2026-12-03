<script lang="ts">
  // Вложение в сообщении: картинка, гифка или файл. Грузится только когда чат открыт.
  import { invoke } from "@tauri-apps/api/core";
  import { onDestroy, onMount } from "svelte";

  type Att = { kind: string; name: string; mime: string; size: number; hash: string; url?: string | null };
  let { att, group, author, onOpen, say }: { att: Att; group: string; author: string; onOpen: (src: string) => void; say: (m: string) => void } = $props();

  let src = $state("");
  let failed = $state("");
  const isPic = $derived(att.kind === "image" || att.kind === "gif");
  const tenorOk = (u: string) => /^https:\/\/([a-z0-9-]+\.)?tenor\.com\//.test(u);

  function size(n: number) {
    if (n < 1024) return n + " Б";
    if (n < 1024 * 1024) return Math.round(n / 1024) + " КБ";
    return (n / 1024 / 1024).toFixed(1) + " МБ";
  }

  onMount(async () => {
    if (att.url) {
      if (tenorOk(att.url)) src = att.url;
      return;
    }
    if (!isPic || !("__TAURI_INTERNALS__" in window)) return;
    try {
      const buf = await invoke<ArrayBuffer>("get_blob", { hash: att.hash, group, author });
      src = URL.createObjectURL(new Blob([buf], { type: att.mime }));
    } catch (e) {
      failed = String(e);
    }
  });
  onDestroy(() => {
    if (src.startsWith("blob:")) URL.revokeObjectURL(src);
  });

  async function save() {
    try {
      const { save } = await import("@tauri-apps/plugin-dialog");
      const path = await save({ defaultPath: att.name });
      if (!path) return;
      await invoke("save_blob", { hash: att.hash, group, author, path });
      say("Файл сохранён");
    } catch (e) {
      say(String(e));
    }
  }
</script>

{#if isPic}
  {#if src}
    <button class="pic" onclick={() => onOpen(src)} title="Открыть">
      <img {src} alt={att.name} loading="lazy" />
    </button>
  {:else}
    <div class="ph">{failed ? "Картинка недоступна: " + failed : "Загружаю картинку..."}</div>
  {/if}
{:else}
  <div class="file">
    <svg aria-hidden="true" width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"></path><path d="M14 2v6h6"></path></svg>
    <div class="fmeta">
      <div class="fname">{att.name}</div>
      <div class="fsize">{size(att.size)}</div>
    </div>
    <button class="fsave" onclick={save}>Сохранить</button>
  </div>
{/if}

<style>
  .pic {
    display: block;
    margin-top: 8px;
    padding: 0;
    border: 1px solid var(--line);
    border-radius: 14px;
    overflow: hidden;
    background: var(--panel);
    cursor: zoom-in;
  }
  img {
    display: block;
    max-width: 320px;
    max-height: 240px;
    object-fit: contain;
  }
  .ph {
    margin-top: 8px;
    width: 240px;
    padding: 30px 12px;
    border-radius: 14px;
    border: 1px solid var(--line);
    background: var(--panel);
    font-size: 12px;
    color: var(--muted);
    text-align: center;
  }
  .file {
    margin-top: 8px;
    display: flex;
    align-items: center;
    gap: 10px;
    max-width: 340px;
    padding: 10px 12px;
    border-radius: 14px;
    border: 1px solid var(--line);
    background: var(--panel);
  }
  .fmeta {
    flex: 1;
    min-width: 0;
  }
  .fname {
    font-size: 13px;
    font-weight: 700;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .fsize {
    font-size: 11px;
    color: var(--muted);
  }
  .fsave {
    height: 30px;
    padding: 0 10px;
    border: 0;
    border-radius: 8px;
    background: var(--accent);
    color: var(--on-accent);
    font-weight: 700;
    font-size: 12px;
  }
</style>
