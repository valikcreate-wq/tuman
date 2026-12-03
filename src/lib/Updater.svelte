<script lang="ts">
  // Автообновление (SPEC 3.12): при запуске проверяем GitHub Releases.
  // Обновление подписано ключом Валеры; без верной подписи Туман его не поставит.
  import { onMount } from "svelte";

  let version = $state("");
  let notes = $state("");
  let progress = $state(-1);
  let error = $state("");
  let update: { downloadAndInstall: (cb: (e: any) => void) => Promise<void> } | null = null;

  onMount(async () => {
    const inTauri = "__TAURI_INTERNALS__" in window;
    if (!inTauri || import.meta.env.DEV) return; // в режиме разработки не проверяем
    try {
      const { check } = await import("@tauri-apps/plugin-updater");
      const u = await check();
      if (u) {
        update = u;
        version = u.version;
        notes = u.body ?? "";
      }
    } catch {
      // Нет интернета или релизов ещё нет: просто молчим.
    }
  });

  async function install() {
    if (!update) return;
    error = "";
    progress = 0;
    let total = 0;
    let got = 0;
    try {
      await update.downloadAndInstall((e) => {
        if (e.event === "Started") total = e.data.contentLength ?? 0;
        if (e.event === "Progress") {
          got += e.data.chunkLength;
          progress = total ? Math.round((got / total) * 100) : 0;
        }
      });
      const { relaunch } = await import("@tauri-apps/plugin-process");
      await relaunch();
    } catch (e) {
      error = String(e);
      progress = -1;
    }
  }
</script>

{#if version}
  <div class="upd glass" role="status">
    <div class="grow">
      <b>Вышла версия {version}</b>
      {#if notes}<div class="notes">{notes}</div>{/if}
      {#if error}<div class="err">Не вышло: {error}</div>{/if}
    </div>
    {#if progress >= 0}
      <div class="bar"><span style:width="{progress}%"></span></div>
    {:else}
      <button class="later" onclick={() => (version = "")}>Потом</button>
      <button class="go" onclick={install}>Обновить</button>
    {/if}
  </div>
{/if}

<style>
  .upd {
    position: absolute;
    left: 50%;
    top: 52px;
    transform: translateX(-50%);
    z-index: 30;
    width: 460px;
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 14px 16px;
    font-size: 13px;
    box-shadow: 0 12px 40px rgba(0, 0, 0, 0.3);
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
  .notes,
  .err {
    margin-top: 4px;
    color: var(--muted);
    white-space: pre-line;
    max-height: 60px;
    overflow: auto;
  }
  .err {
    color: var(--danger);
  }
  button {
    height: 34px;
    padding: 0 14px;
    border: 0;
    border-radius: 10px;
    font-weight: 700;
  }
  .go {
    background: var(--accent);
    color: var(--on-accent);
  }
  .later {
    background: var(--panel);
    color: var(--text);
  }
  .bar {
    width: 120px;
    height: 6px;
    border-radius: 3px;
    background: var(--panel);
    overflow: hidden;
  }
  .bar span {
    display: block;
    height: 100%;
    background: var(--accent);
    transition: width 0.2s;
  }
</style>
