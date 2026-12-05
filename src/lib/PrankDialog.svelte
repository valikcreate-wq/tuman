<script lang="ts">
  // Прикол для друга: свои обои и скример на кнопке GIF. Файлы уходят только ему.
  import { invoke } from "@tauri-apps/api/core";

  type FileRef = { hash: string; mime: string; size: number };
  let { target, nick, onDone, onClose, onError }: { target: string; nick: string; onDone: () => void; onClose: () => void; onError: (m: string) => void } = $props();

  let wallpaper: FileRef | null = $state(null);
  let screamer: FileRef | null = $state(null);
  let sound: FileRef | null = $state(null);
  let names = $state({ wallpaper: "", screamer: "", sound: "" });
  let autoRemove = $state(true);
  let busy = $state(false);

  async function pick(kind: "wallpaper" | "screamer" | "sound", e: Event) {
    const f = (e.target as HTMLInputElement).files?.[0];
    (e.target as HTMLInputElement).value = "";
    if (!f) return;
    if (f.size > 25 * 1024 * 1024) return onError("Файл больше 25 МБ");
    busy = true;
    try {
      const ref = await invoke<FileRef>("put_prank_file", new Uint8Array(await f.arrayBuffer()), {
        headers: { "x-mime": f.type || "application/octet-stream" },
      });
      if (kind === "wallpaper") wallpaper = ref;
      if (kind === "screamer") screamer = ref;
      if (kind === "sound") sound = ref;
      names[kind] = f.name;
    } catch (err) {
      onError(String(err));
    } finally {
      busy = false;
    }
  }

  async function enable() {
    busy = true;
    try {
      await invoke("set_prank", { target, wallpaper, screamer, sound, autoRemove });
      onDone();
    } catch (err) {
      onError(String(err));
    } finally {
      busy = false;
    }
  }
</script>

<div class="bg" role="presentation" onclick={(e) => e.target === e.currentTarget && onClose()}>
  <div class="box glass">
    <h3>Прикол для {nick}</h3>
    <p>У него будут свои обои, а кнопка «GIF» вместо гифок покажет скример на весь экран. Видит только он, остальные ничего не узнают.</p>

    <label class="row">
      <span class="grow">Обои<small>{names.wallpaper || "картинка или гифка"}</small></span>
      <span class="btn">Выбрать<input type="file" accept="image/*" onchange={(e) => pick("wallpaper", e)} /></span>
    </label>
    <label class="row">
      <span class="grow">Скример<small>{names.screamer || "картинка, гифка или видео"}</small></span>
      <span class="btn">Выбрать<input type="file" accept="image/*,video/*" onchange={(e) => pick("screamer", e)} /></span>
    </label>
    <label class="row">
      <span class="grow">Звук скримера<small>{names.sound || "необязательно: крик, mp3/wav/ogg"}</small></span>
      <span class="btn">Выбрать<input type="file" accept="audio/*" onchange={(e) => pick("sound", e)} /></span>
    </label>
    <label class="check"><input type="checkbox" bind:checked={autoRemove} /> Убрать всё само, когда сработает</label>

    <div class="foot">
      <button class="ghost" onclick={onClose}>Отмена</button>
      <button class="go" disabled={busy || (!wallpaper && !screamer)} onclick={enable}>{busy ? "Загружаю..." : "Включить прикол"}</button>
    </div>
  </div>
</div>

<style>
  .bg {
    position: absolute;
    inset: 0;
    z-index: 30;
    background: rgba(0, 0, 0, 0.4);
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .box {
    width: 440px;
    padding: 22px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  h3 {
    margin: 0;
    font-size: 20px;
  }
  p {
    margin: 0 0 6px;
    font-size: 13px;
    line-height: 1.5;
    color: var(--muted);
  }
  .row {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 12px;
    border-radius: 12px;
    background: var(--panel);
    font-size: 14px;
    font-weight: 600;
    cursor: pointer;
  }
  .grow {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  small {
    font-size: 11px;
    font-weight: 500;
    color: var(--muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .btn {
    position: relative;
    padding: 7px 12px;
    border-radius: 9px;
    background: var(--accent);
    color: var(--on-accent);
    font-size: 12px;
    font-weight: 700;
  }
  .btn input {
    position: absolute;
    inset: 0;
    opacity: 0;
    cursor: pointer;
  }
  .check {
    display: flex;
    gap: 8px;
    align-items: center;
    font-size: 13px;
    accent-color: var(--accent);
  }
  .foot {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 6px;
  }
  .go,
  .ghost {
    height: 38px;
    padding: 0 16px;
    border: 0;
    border-radius: 10px;
    font-weight: 700;
  }
  .go {
    background: var(--accent);
    color: var(--on-accent);
  }
  .go:disabled {
    opacity: 0.5;
  }
  .ghost {
    background: var(--panel);
    color: var(--text);
  }
</style>
