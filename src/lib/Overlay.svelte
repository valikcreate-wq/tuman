<script lang="ts">
  // Оверлей «кто говорит» (SPEC 3.7): прозрачный, поверх игры, клики проходят насквозь.
  import { invoke } from "@tauri-apps/api/core";
  import { listen } from "@tauri-apps/api/event";
  import { onMount } from "svelte";

  type Peer = { id: string; nick: string; speaking: boolean; voice: string | null };
  let peers: Peer[] = $state([]);
  let meSpeaking = $state(false);
  let me = $state({ nick: "", voice: null as string | null });

  onMount(() => {
    const load = () => invoke<{ nick: string; voice: string | null }>("get_me").then((m) => (me = m)).catch(() => {});
    load();
    const t = setInterval(load, 5000);
    const off = listen<[Peer[], boolean]>("peers", (e) => {
      peers = e.payload[0];
      meSpeaking = e.payload[1];
    });
    return () => {
      clearInterval(t);
      off.then((f) => f());
    };
  });

  const room = $derived(me.voice ? peers.filter((p) => p.voice === me.voice) : []);
</script>

{#if me.voice}
  <div class="list">
    <div class="row" class:on={meSpeaking}><span class="dot"></span>{me.nick}</div>
    {#each room as p (p.id)}
      <div class="row" class:on={p.speaking}><span class="dot"></span>{p.nick}</div>
    {/each}
  </div>
{/if}

<style>
  :global(html),
  :global(body) {
    background: transparent !important;
  }
  .list {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-family: "Manrope Variable", system-ui, sans-serif;
  }
  .row {
    align-self: flex-start;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 5px 10px;
    border-radius: 999px;
    background: rgba(10, 14, 17, 0.55);
    color: rgba(241, 242, 238, 0.75);
    font-size: 13px;
    font-weight: 700;
    text-shadow: 0 1px 2px rgba(0, 0, 0, 0.6);
    transition: all 0.12s;
  }
  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: rgba(255, 255, 255, 0.3);
  }
  .row.on {
    color: #fff;
    background: rgba(10, 14, 17, 0.8);
    box-shadow: 0 0 0 2px var(--accent, #e9a35b);
  }
  .row.on .dot {
    background: var(--accent, #e9a35b);
  }
</style>
