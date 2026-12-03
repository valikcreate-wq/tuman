<script lang="ts">
  // Окно призыва (SPEC 3.6): маленькое, прозрачное, поверх игры. Закрывается само через 30 сек.
  import { invoke } from "@tauri-apps/api/core";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { onMount } from "svelte";

  type S = { id: string; from: string; nick: string; group_name: string; game: string | null };
  let data: S | null = $state(null);
  let left = $state(30);

  function decode(d: string): S | null {
    try {
      const b64 = d.replace(/-/g, "+").replace(/_/g, "/");
      const bin = atob(b64 + "=".repeat((4 - (b64.length % 4)) % 4));
      return JSON.parse(new TextDecoder().decode(Uint8Array.from(bin, (c) => c.charCodeAt(0))));
    } catch {
      return null;
    }
  }

  // Звук уведомления: два тона, без файлов.
  function chime() {
    try {
      const ctx = new AudioContext();
      [880, 1175].forEach((f, i) => {
        const o = ctx.createOscillator();
        const g = ctx.createGain();
        o.frequency.value = f;
        o.type = "sine";
        const t = ctx.currentTime + i * 0.18;
        g.gain.setValueAtTime(0, t);
        g.gain.linearRampToValueAtTime(0.25, t + 0.02);
        g.gain.exponentialRampToValueAtTime(0.001, t + 0.35);
        o.connect(g).connect(ctx.destination);
        o.start(t);
        o.stop(t + 0.4);
      });
      setTimeout(() => ctx.close(), 1000);
    } catch {}
  }

  const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
  const close = () => {
    if (inTauri) getCurrentWindow().close();
  };

  async function answer(yes: boolean) {
    if (data) {
      try {
        await invoke("summon_reply", { to: data.from, id: data.id, yes });
      } catch {}
    }
    close();
  }

  onMount(() => {
    data = decode(new URLSearchParams(location.search).get("d") ?? "");
    chime();
    const t = setInterval(() => {
      left -= 1;
      if (left <= 0) close();
    }, 1000);
    return () => clearInterval(t);
  });
</script>

{#if data}
  <div class="card">
    <div class="top">
      <span class="who">{data.nick} зовёт{data.game ? ` в ${data.game}` : data.group_name ? ` в «${data.group_name}»` : ""}</span>
      <span class="left">{left}</span>
    </div>
    <div class="big">Зайди, заебал</div>
    <div class="btns">
      <button class="no" onclick={() => answer(false)}>Нет</button>
      <button class="yes" onclick={() => answer(true)}>Да</button>
    </div>
  </div>
{/if}

<style>
  :global(html),
  :global(body) {
    background: transparent !important;
  }
  .card {
    position: fixed;
    inset: 8px;
    box-sizing: border-box;
    padding: 16px 18px;
    border-radius: 18px;
    background: rgba(14, 19, 23, 0.9);
    border: 1px solid rgba(255, 255, 255, 0.12);
    color: #f1f2ee;
    font-family: "Manrope Variable", system-ui, sans-serif;
    display: flex;
    flex-direction: column;
    gap: 8px;
    animation: pop 0.25s cubic-bezier(0.2, 0.8, 0.2, 1.2);
  }
  .top {
    display: flex;
    justify-content: space-between;
    font-size: 13px;
    color: #a3adad;
    font-weight: 600;
  }
  .left {
    font-variant-numeric: tabular-nums;
  }
  .big {
    font-size: 30px;
    font-weight: 800;
    letter-spacing: -0.02em;
    color: var(--accent, #e9a35b);
  }
  .btns {
    margin-top: auto;
    display: flex;
    gap: 8px;
  }
  button {
    flex: 1;
    height: 40px;
    border: 0;
    border-radius: 12px;
    font: inherit;
    font-weight: 800;
    cursor: pointer;
  }
  .yes {
    background: var(--accent, #e9a35b);
    color: var(--on-accent, #15110b);
  }
  .no {
    background: rgba(255, 255, 255, 0.08);
    color: #f1f2ee;
  }
  @keyframes pop {
    from {
      transform: translateY(-12px) scale(0.96);
      opacity: 0;
    }
  }
</style>
