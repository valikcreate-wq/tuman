<script lang="ts">
  import "@fontsource-variable/manrope";
  import "../app.css";
  import { onMount } from "svelte";
  import { init } from "$lib/theme.svelte";

  onMount(() => {
    init();
  });

  let { children } = $props();
</script>

{@render children()}
