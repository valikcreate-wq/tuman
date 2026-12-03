<script lang="ts">
  import "@fontsource-variable/manrope";
  import "../app.css";
  import { onMount } from "svelte";
  import { init } from "$lib/theme.svelte";
  import Summon from "$lib/Summon.svelte";
  import Overlay from "$lib/Overlay.svelte";

  // Маленькие окна (призыв, оверлей) открывают ту же страницу с ?view=...
  const view = typeof location !== "undefined" ? new URLSearchParams(location.search).get("view") : null;

  onMount(() => {
    init();
  });

  let { children } = $props();
</script>

{#if view === "summon"}
  <Summon />
{:else if view === "overlay"}
  <Overlay />
{:else}
  {@render children()}
{/if}
