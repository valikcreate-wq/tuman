<script lang="ts">
  import { getCurrentWindow } from "@tauri-apps/api/window";

  // Вне Tauri (просто в браузере) окна нет: кнопки ничего не делают.
  const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
  const win = inTauri ? getCurrentWindow() : null;
  // На Mac у окна свои кнопки (светофор слева), наши там не нужны.
  const isMac = typeof navigator !== "undefined" && /Mac/.test(navigator.platform || navigator.userAgent);
</script>

<header class="bar" class:mac={isMac} data-tauri-drag-region>
  <div class="brand" data-tauri-drag-region>
    <svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="var(--accent)" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 18 9 8l4 6 3-4 5 8z"></path><path d="M2 21h20"></path></svg>
    Туман
  </div>
  {#if !isMac}
  <div class="ctrls">
    <button aria-label="Свернуть" onclick={() => win?.minimize()}>
      <svg aria-hidden="true" width="12" height="12" viewBox="0 0 12 12"><path d="M1 6h10" stroke="currentColor"></path></svg>
    </button>
    <button aria-label="Развернуть" onclick={() => win?.toggleMaximize()}>
      <svg aria-hidden="true" width="12" height="12" viewBox="0 0 12 12"><rect x="1.5" y="1.5" width="9" height="9" fill="none" stroke="currentColor"></rect></svg>
    </button>
    <button aria-label="Закрыть" title="Закрыть (что делает крестик, выбирается в настройках)" class="close" onclick={() => win?.close()}>
      <svg aria-hidden="true" width="12" height="12" viewBox="0 0 12 12"><path d="M1.5 1.5l9 9M10.5 1.5l-9 9" stroke="currentColor"></path></svg>
    </button>
  </div>
  {/if}
</header>

<style>
  .bar {
    height: 40px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 0 2px 0 6px;
    flex-shrink: 0;
  }
  .bar.mac {
    padding-left: 78px;
  }
  .brand {
    display: flex;
    align-items: center;
    gap: 10px;
    font-weight: 700;
    font-size: 14px;
    letter-spacing: 0.02em;
  }
  .ctrls {
    display: flex;
  }
  .ctrls button {
    width: 46px;
    height: 32px;
    border: 0;
    background: transparent;
    color: var(--text);
    border-radius: 8px;
  }
  .ctrls button:hover {
    background: var(--panel);
  }
  .ctrls .close:hover {
    background: var(--danger);
    color: #fff;
  }
</style>
