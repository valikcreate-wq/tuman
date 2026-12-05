<script lang="ts">
  import { onMount } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { listen } from "@tauri-apps/api/event";
  import TitleBar from "$lib/TitleBar.svelte";
  import JoinScreen from "$lib/JoinScreen.svelte";
  import AccessPanel from "$lib/AccessPanel.svelte";
  import Settings from "$lib/Settings.svelte";
  import Splash from "$lib/Splash.svelte";
  import Updater from "$lib/Updater.svelte";
  import AttachmentView from "$lib/Attachment.svelte";
  import GifPicker from "$lib/GifPicker.svelte";

  type Playing = { name: string; since: number };
  type Faceit = { nick: string; level: number; elo: number; delta: number | null; last5: boolean[] };
  type Peer = { id: string; nick: string; speaking: boolean; ping_ms: number | null; relay: boolean; voice: string | null; game?: Playing | null; faceit?: Faceit | null; voice_ms?: number | null };
  function gameText(g: Playing | null | undefined) {
    if (!g) return "";
    const min = Math.max(0, Math.round((Date.now() - g.since) / 60000));
    return `В игре · ${g.name} · ${min < 60 ? min + " мин" : Math.floor(min / 60) + " ч " + (min % 60) + " мин"}`;
  }
  type Att = { kind: string; name: string; mime: string; size: number; hash: string; url?: string | null };
  type Chat = { id: string; group: string; from: string; nick: string; text: string; ts: number; mine: boolean; attachments?: Att[] };
  type Group = { id: string; name: string; members: string[] };
  type Devices = { inputs: string[]; outputs: string[] };
  type StateV = { id: string; nick: string; member: boolean; admin: boolean; join: string };
  type Req = { id: string; nick: string; key: string; at: number };
  type Member = { id: string; nick: string; admin: boolean; online: boolean; me: boolean };

  const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
  const palette = ["#5E7F73", "#6B6FA0", "#8A5E7A", "#4F7792", "#B9774A", "#7A8A4F", "#A0656B"];
  function colorFor(id: string) {
    let h = 0;
    for (const c of id) h = (h * 31 + c.charCodeAt(0)) >>> 0;
    return palette[h % palette.length];
  }

  let loaded = $state(false);
  let me: StateV = $state({ id: "", nick: "", member: false, admin: false, join: "" });
  const nick = $derived(me.nick);
  let nickDraft = $state("");
  // Комп админа без ника: спросить ник, тогда он сам себе выпишет пропуск.
  const needNick = $derived(loaded && me.admin && !me.member);
  let requests: Req[] = $state([]);
  let members: Member[] = $state([]);
  let showAccess = $state(false);

  let peers: Peer[] = $state([]);
  let meSpeaking = $state(false);
  let messages: Chat[] = $state([]);
  let draft = $state("");

  // Группы и голос
  let groups: Group[] = $state([{ id: "general", name: "Общий", members: [] }]);
  let current = $state("general");
  let voiceGroup: string | null = $state(null);
  let unread: Record<string, number> = $state({});
  const cur = $derived(groups.find((g) => g.id === current) ?? groups[0]);
  const inVoiceHere = $derived(voiceGroup === current);
  const voicePeers = $derived(peers.filter((p) => p.voice === current));
  const onlineNotInVoice = $derived(
    peers.filter((p) => p.voice !== current && (current === "general" || cur.members.includes(p.id))),
  );
  function short(name: string) {
    const w = name.trim().split(/\s+/);
    return (w.length > 1 ? w[0][0] + w[1][0] : name.slice(0, 2)).toUpperCase();
  }
  async function openGroup(id: string) {
    current = id;
    unread[id] = 0;
    messages = inTauri ? await invoke<Chat[]>("list_messages", { group: id }) : [];
    scrollDown();
  }
  async function setVoiceGroup(g: string | null) {
    try {
      await invoke("set_voice_group", { group: g });
      voiceGroup = g;
    } catch (err) {
      say(String(err));
    }
  }

  // Создать группу / позвать в группу
  let groupDialog: "create" | "add" | null = $state(null);
  let groupName = $state("");
  let picked: Record<string, boolean> = $state({});
  function openGroupDialog(kind: "create" | "add") {
    groupDialog = kind;
    groupName = "";
    picked = {};
  }
  async function submitGroup(e: SubmitEvent) {
    e.preventDefault();
    const ids = Object.keys(picked).filter((k) => picked[k]);
    try {
      if (groupDialog === "create") {
        const g = await invoke<Group>("create_group", { name: groupName, members: ids });
        groupDialog = null;
        await openGroup(g.id);
      } else {
        await invoke("add_members", { group: current, members: ids });
        groupDialog = null;
      }
    } catch (err) {
      say(String(err));
    }
  }

  let openMic = $state(false);
  let muted = $state(false);
  let deafened = $state(false);


  let showSettings = $state(false);
  // Заставка при запуске (если не выключена в оформлении). ?demo=… её не показывает.
  let showSplash = $state(
    typeof localStorage !== "undefined" &&
      !new URLSearchParams(location.search).has("demo") &&
      (() => {
        try {
          return JSON.parse(localStorage.getItem("tuman-theme") || "{}").splash !== false;
        } catch {
          return true;
        }
      })(),
  );
  // Громкость друзей для меня (0..2) и открытая карточка друга
  let volumes: Record<string, number> = $state({});
  let card: Peer | null = $state(null);
  // Объёмный звук: где звучит друг
  let spatialOn = $state(false);
  let positions: Record<string, number> = $state({});
  $effect(() => {
    if (card && inTauri) {
      invoke<{ spatial: boolean; positions: Record<string, number> }>("get_extras").then((e) => {
        spatialOn = e.spatial;
        positions = e.positions;
      });
    }
  });
  async function setPos(id: string, pos: number) {
    positions[id] = pos;
    await invoke("set_position", { id, pos });
  }
  const DIRS = ["Спереди", "Спереди справа", "Справа", "Сзади справа", "Сзади", "Сзади слева", "Слева", "Спереди слева"];
  async function setVolume(id: string, v: number) {
    volumes[id] = v;
    if (inTauri) await invoke("set_volume", { id, volume: v });
  }
  let settingsTab: "bg" | "style" | "audio" = $state("bg");
  function openSettings(tab: "bg" | "style" | "audio") {
    settingsTab = tab;
    showSettings = true;
  }

  let toast = $state("");
  let toastTimer: ReturnType<typeof setTimeout>;
  function say(text: string) {
    toast = text;
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => (toast = ""), 3500);
  }

  let msgsEl: HTMLDivElement | undefined = $state();
  function scrollDown() {
    requestAnimationFrame(() => msgsEl?.scrollTo({ top: msgsEl.scrollHeight }));
  }

  onMount(() => {
    if (!inTauri) {
      // Просмотр экранов в обычном браузере: ?demo=join или ?demo=admin
      const demo = new URLSearchParams(location.search).get("demo");
      if (demo === "join") {
        loaded = true;
      } else if (demo === "admin") {
        me = { id: "x", nick: "Валера", member: true, admin: true, join: "" };
        requests = [
          { id: "a", nick: "Алихан", key: "7F3A·C91E", at: Date.now() - 5 * 60000 },
          { id: "n", nick: "Нурик", key: "B20D·44F7", at: Date.now() - 65 * 60000 },
        ];
        members = [
          { id: "v", nick: "Валера", admin: true, online: true, me: true },
          { id: "z", nick: "Жека", admin: false, online: true, me: false },
          { id: "d", nick: "Дамир", admin: false, online: false, me: false },
        ];
        peers = [
          { id: "z", nick: "Жека", speaking: true, ping_ms: 14, relay: false, voice: "general", game: { name: "CS2", since: Date.now() - 41 * 60000 }, faceit: { nick: "zheka_cs", level: 7, elo: 1625, delta: 23, last5: [true, true, false, true, false] } },
          { id: "d", nick: "Дамир", speaking: false, ping_ms: 41, relay: true, voice: null },
        ];
        groups = [
          { id: "general", name: "Общий", members: ["v", "z", "d"] },
          { id: "cs", name: "CS2 пати", members: ["v", "z"] },
        ];
        unread = { cs: 3 };
        voiceGroup = "general";
        const t = Date.now();
        messages = [
          { id: "1", group: "general", from: "z", nick: "Жека", text: "го катку", ts: t - 86400000, mine: false },
          { id: "2", group: "general", from: "v", nick: "Валера", text: "через 5 минут", ts: t - 60000, mine: true },
          { id: "3", group: "general", from: "z", nick: "Жека", text: "конфиг", ts: t - 30000, mine: false, attachments: [{ kind: "file", name: "autoexec.cfg", mime: "text/plain", size: 18432, hash: "" }] },
        ];
        loaded = true;
        showAccess = new URLSearchParams(location.search).get("panel") !== "none";
      }
      return;
    }
    const offs: Array<() => void> = [];
    // Окно пересоздано после игры: заставку не показываем.
    invoke<boolean>("first_window").then((first) => {
      if (!first) showSplash = false;
    });
    listen<[Peer[], boolean]>("peers", (e) => {
      peers = e.payload[0];
      meSpeaking = e.payload[1];
    }).then((f) => offs.push(f));
    listen<Chat>("chat", (e) => {
      if (e.payload.group === current) {
        messages.push(e.payload);
        scrollDown();
      } else {
        unread[e.payload.group] = (unread[e.payload.group] ?? 0) + 1;
      }
    }).then((f) => offs.push(f));
    listen<Group[]>("groups", (e) => (groups = e.payload)).then((f) => offs.push(f));
    listen<Prank | null>("prank", (e) => loadPrank(e.payload)).then((f) => offs.push(f));
    invoke<Prank | null>("get_my_prank").then(loadPrank).catch(() => {});
    listen<{ muted: boolean; deafened: boolean }>("voice-state", (e) => {
      muted = e.payload.muted;
      deafened = e.payload.deafened;
    }).then((f) => offs.push(f));
    listen<string>("toast", (e) => say(e.payload)).then((f) => offs.push(f));
    listen<StateV>("state", (e) => {
      me = e.payload;
      if (me.member) loadAccess();
    }).then((f) => offs.push(f));
    listen<Req[]>("requests", (e) => (requests = e.payload)).then((f) => offs.push(f));
    listen<Member[]>("members", (e) => (members = e.payload)).then((f) => offs.push(f));

    invoke<StateV & { open_mic: boolean; volumes: Record<string, number>; voice: string | null; muted: boolean; deafened: boolean }>("get_me")
      .then((m) => {
        muted = m.muted;
        deafened = m.deafened;
        volumes = m.volumes ?? {};
        voiceGroup = m.voice;
        me = { id: m.id, nick: m.nick, member: m.member, admin: m.admin, join: m.join };
        openMic = m.open_mic;
        loaded = true;
        if (m.member) loadAccess();
      })
      .catch((e) => say("Сеть не запустилась: " + e));
    return () => offs.forEach((f) => f());
  });

  async function loadAccess() {
    members = await invoke<Member[]>("list_members");
    groups = await invoke<Group[]>("list_groups");
    if (!messages.length) await openGroup(current);
    if (me.admin) requests = await invoke<Req[]>("list_requests");
  }

  async function saveNick(e: SubmitEvent) {
    e.preventDefault();
    try {
      await invoke("set_nick", { nick: nickDraft });
      nickDraft = "";
      say("Ник сменён");
    } catch (err) {
      say(String(err));
    }
  }

  function openInvite() {
    if (me.admin) showAccess = true;
    else say("Коды приглашения даёт админ. Попроси его, и он пришлёт код другу.");
  }

  // ---------- прикол (если админ включил его на мне) ----------
  type FileRef = { hash: string; mime: string; size: number };
  type Prank = { wallpaper: FileRef | null; screamer: FileRef | null; sound: FileRef | null; auto_remove: boolean };
  let prank: Prank | null = $state(null);
  let prankUrls = $state({ wallpaper: "", screamer: "", sound: "" });
  let screaming = $state(false);
  let screamCanClose = $state(false);
  async function loadPrank(p: Prank | null) {
    for (const u of Object.values(prankUrls)) if (u) URL.revokeObjectURL(u);
    prankUrls = { wallpaper: "", screamer: "", sound: "" };
    prank = p;
    if (!p) return;
    const url = async (f: FileRef | null) => {
      if (!f) return "";
      const buf = await invoke<ArrayBuffer>("prank_file", { hash: f.hash });
      return URL.createObjectURL(new Blob([buf], { type: f.mime }));
    };
    prankUrls = { wallpaper: await url(p.wallpaper), screamer: await url(p.screamer), sound: await url(p.sound) };
  }
  function onGifButton() {
    if (prank?.screamer) {
      screaming = true;
      screamCanClose = false;
      setTimeout(() => (screamCanClose = true), 1200);
      if (prankUrls.sound) {
        const a = new Audio(prankUrls.sound);
        a.volume = 1; // на полную громкость Тумана
        a.play().catch(() => {});
      }
      return;
    }
    showGifs = !showGifs;
  }
  function closeScream() {
    if (!screamCanClose) return;
    screaming = false;
    invoke("prank_fired").catch(() => {});
  }

  // ---------- файлы и гифки ----------
  let fileInput: HTMLInputElement | undefined = $state();
  let showGifs = $state(false);
  let viewer = $state("");
  let dragOver = $state(false);
  let sending = $state(false);

  async function sendFiles(files: FileList | File[]) {
    for (const f of Array.from(files)) {
      if (f.size > 25 * 1024 * 1024) {
        say(`«${f.name}» больше 25 МБ`);
        continue;
      }
      sending = true;
      try {
        const buf = new Uint8Array(await f.arrayBuffer());
        const m = await invoke<Chat>("send_file", buf, {
          headers: {
            "x-group": current,
            "x-name": encodeURIComponent(f.name || "картинка.png"),
            "x-mime": f.type || "application/octet-stream",
            "x-text": "",
          },
        });
        messages.push(m);
        scrollDown();
      } catch (err) {
        say(String(err));
      } finally {
        sending = false;
      }
    }
  }
  function onPaste(e: ClipboardEvent) {
    const files = Array.from(e.clipboardData?.files ?? []);
    if (files.length) {
      e.preventDefault();
      sendFiles(files);
    }
  }
  function onDrop(e: DragEvent) {
    e.preventDefault();
    dragOver = false;
    if (e.dataTransfer?.files.length) sendFiles(e.dataTransfer.files);
  }
  async function pickGif(url: string, name: string) {
    showGifs = false;
    try {
      const m = await invoke<Chat>("send_gif", { group: current, url, name });
      messages.push(m);
      scrollDown();
    } catch (err) {
      say(String(err));
    }
  }

  async function send(e: SubmitEvent) {
    e.preventDefault();
    const text = draft.trim();
    if (!text) return;
    if (!inTauri) return;
    try {
      const m = await invoke<Chat>("send_chat", { group: current, text });
      messages.push(m);
      draft = "";
      scrollDown();
    } catch (err) {
      say(String(err));
    }
  }

  function applyVoice() {
    if (inTauri) invoke("set_voice", { openMic, muted, deafened });
  }
  function toggleMute() {
    muted = !muted;
    applyVoice();
  }
  function toggleDeaf() {
    deafened = !deafened;
    applyVoice();
  }



  function time(ts: number) {
    return new Date(ts).toTimeString().slice(0, 5);
  }
  function dayLabel(ts: number) {
    const d = new Date(ts);
    const today = new Date();
    const y = new Date(Date.now() - 86400000);
    if (d.toDateString() === today.toDateString()) return "Сегодня";
    if (d.toDateString() === y.toDateString()) return "Вчера";
    return d.toLocaleDateString("ru-RU", { day: "numeric", month: "long" });
  }

  const onlinePings = $derived(voicePeers.map((p) => p.ping_ms).filter((x): x is number => x != null));
  const avgPing = $derived(onlinePings.length ? Math.round(onlinePings.reduce((a, b) => a + b, 0) / onlinePings.length) : null);
  const modeText = $derived(muted ? "Микрофон выключен" : deafened ? "Звук выключен" : openMic ? "По голосу" : "Push-to-talk · V");
</script>

<div class="app">
  <div class="bg" aria-hidden="true" style:background-image={prankUrls.wallpaper ? `url(${prankUrls.wallpaper})` : null}></div>
  <div class="tint" aria-hidden="true"></div>

  <div class="shell">
    <TitleBar />

    {#if loaded && !me.member && !me.admin}
    <JoinScreen join={me.join} nick={me.nick} onError={say} />
    {:else}
    <div class="cols">
      <nav aria-label="Группы" class="groups glass">
        {#each groups as g (g.id)}
          <div class="g-wrap">
            <span class="g-bar" style:height={g.id === current ? "28px" : g.id === voiceGroup ? "8px" : "0px"}></span>
            <button class="g" class:active={g.id === current} aria-label={g.name} title={g.name} onclick={() => openGroup(g.id)}>
              {short(g.name)}
              {#if unread[g.id]}<span class="badge">{unread[g.id] > 99 ? "99+" : unread[g.id]}</span>{/if}
            </button>
          </div>
        {/each}
        <button class="g-add" aria-label="Создать группу" title="Создать группу" onclick={() => openGroupDialog("create")}>
          <svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M12 5v14M5 12h14"></path></svg>
        </button>
        <div style="flex: 1"></div>
        <button class="g-req" aria-label="Настройки" title="Настройки: оформление, звук, профиль" onclick={() => openSettings("bg")}>
          <svg aria-hidden="true" width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"></circle><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z"></path></svg>
        </button>
        {#if me.admin}
        <button class="g-req" aria-label="Заявки на вход: {requests.length}" title="Заявки и доступ" onclick={() => (showAccess = true)}>
          <svg aria-hidden="true" width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z"></path><path d="m9 12 2 2 4-4"></path></svg>
          {#if requests.length}<span class="badge acc">{requests.length}</span>{/if}
        </button>
        {/if}
      </nav>

      <aside class="room glass">
        <div class="room-head">
          <div class="eyebrow">Группа · голос</div>
          <h1>{cur.name}</h1>
          <div class="room-stat">
            <span class="dot" style:background={voicePeers.length || inVoiceHere ? "var(--ok)" : "var(--muted)"}></span>
            {voicePeers.length + (inVoiceHere ? 1 : 0)} в голосе{#if avgPing != null} · {avgPing} мс{/if}
            {#if voicePeers.some((p) => p.relay)}· через релей{/if}
          </div>
          {#if !inVoiceHere}
            <button class="join-voice" onclick={() => setVoiceGroup(current)}>
              {voiceGroup ? `Перейти в голос «${cur.name}»` : "Войти в голос"}
            </button>
          {:else}
            <button class="join-voice soft" title="Всем в группе придёт окно «Зайди, заебал» (клавиша F9)" onclick={() => invoke("summon")}>
              Позвать всех · F9
            </button>
          {/if}
        </div>

        <div class="members">
          {#if inVoiceHere}
          <div class="member" class:speaking={meSpeaking}>
            <div class="ava" style:background="var(--accent)" style:color="var(--on-accent)">{(nick || "?")[0]}</div>
            <div class="m-text">
              <div class="m-name">{nick || "Я"}</div>
              <div class="m-status">{meSpeaking ? "Говорит" : "Это ты"}</div>
            </div>
            {#if muted}
              <svg role="img" aria-label="Микрофон выключен" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="var(--muted)" stroke-width="2" stroke-linecap="round"><path d="M9 9v3a3 3 0 0 0 5 2.2M15 9.3V5a3 3 0 0 0-5.7-1.3"></path><path d="M19 11a7 7 0 0 1-1 3.5M5 11a7 7 0 0 0 11 5.7M12 19v3M3 3l18 18"></path></svg>
            {/if}
            {#if meSpeaking}
              <div role="img" aria-label="Говорит" class="eq"><span style="height:6px"></span><span style="height:14px"></span><span style="height:9px"></span></div>
            {/if}
          </div>
          {/if}
          {#each voicePeers as p (p.id)}
            <button class="member as-btn" class:speaking={p.speaking} onclick={() => (card = p)} title="Громкость и связь">
              <div class="ava" style:background={colorFor(p.id)}>{(p.nick || "?")[0]}</div>
              <div class="m-text">
                <div class="m-name">{p.nick}</div>
                <div class="m-status">
                  {p.speaking ? "Говорит" : p.game ? gameText(p.game) : "В голосе"}{#if p.ping_ms != null && !p.game} · {p.ping_ms} мс{/if}{#if (volumes[p.id] ?? 1) === 0} · заглушён{:else if (volumes[p.id] ?? 1) !== 1} · {Math.round((volumes[p.id] ?? 1) * 100)}%{/if}
                </div>
              </div>
              {#if p.speaking}
                <div role="img" aria-label="Говорит" class="eq"><span style="height:6px"></span><span style="height:14px"></span><span style="height:9px"></span></div>
              {/if}
            </button>
          {/each}
          {#each onlineNotInVoice as p (p.id)}
            <button class="member as-btn away" onclick={() => (card = p)} title="Громкость и связь">
              <div class="ava" style:background={colorFor(p.id)}>{(p.nick || "?")[0]}</div>
              <div class="m-text">
                <div class="m-name">{p.nick}</div>
                <div class="m-status">{p.game ? gameText(p.game) : p.voice ? `В голосе «${groups.find((g) => g.id === p.voice)?.name ?? "другой группы"}»` : "В сети, не в голосе"}</div>
              </div>
            </button>
          {/each}
          {#if current !== "general"}
            <button class="invite" onclick={() => openGroupDialog("add")}>
              <svg aria-hidden="true" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M12 5v14M5 12h14"></path></svg>
              Позвать в группу
            </button>
          {/if}
          <button class="invite" onclick={openInvite}>
            <svg aria-hidden="true" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M12 5v14M5 12h14"></path></svg>
            Пригласить друга по коду
          </button>
        </div>

        <div class="me">
          <div class="me-ava">{(nick || "?")[0]}</div>
          <button class="m-text me-open" onclick={() => openSettings("audio")} title="Звук и профиль">
            <div class="me-name">{nick || "Я"}</div>
            <div class="me-sub">{voiceGroup ? modeText : "Не в голосе"}</div>
          </button>
          <button class="icon-btn" class:off={muted} aria-label={muted ? "Включить микрофон" : "Выключить микрофон"} aria-pressed={muted} onclick={toggleMute}>
            <svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><rect x="9" y="2" width="6" height="12" rx="3"></rect><path d="M5 11a7 7 0 0 0 14 0M12 18v4"></path></svg>
          </button>
          <button class="icon-btn" class:off={deafened} aria-label={deafened ? "Включить звук" : "Выключить звук"} aria-pressed={deafened} onclick={toggleDeaf}>
            <svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M3 14v-2a9 9 0 0 1 18 0v2"></path><rect x="3" y="14" width="5" height="7" rx="2"></rect><rect x="16" y="14" width="5" height="7" rx="2"></rect></svg>
          </button>
          <button class="icon-btn hang" aria-label="Выйти из голоса" title="Выйти из голоса" disabled={!voiceGroup} onclick={() => setVoiceGroup(null)}>
            <svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M22 16.9v3a2 2 0 0 1-2.2 2A19.8 19.8 0 0 1 2.1 4.2 2 2 0 0 1 4.1 2h3a2 2 0 0 1 2 1.7c.1 1 .4 1.9.7 2.8a2 2 0 0 1-.5 2.1L8 9.8a16 16 0 0 0 6 6l1.3-1.3a2 2 0 0 1 2.1-.4c.9.3 1.8.6 2.8.7a2 2 0 0 1 1.7 2z" transform="rotate(135 12 12)"></path></svg>
          </button>
        </div>
      </aside>

      <main class="chat glass" class:drag={dragOver} ondragover={(e) => { e.preventDefault(); dragOver = true; }} ondragleave={() => (dragOver = false)} ondrop={onDrop}>
        <div class="chat-head">
          <div class="ch-title">
            <svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="var(--muted)" stroke-width="2" stroke-linecap="round"><path d="M4 9h16M4 15h16M10 3 8 21M16 3l-2 18"></path></svg>
            <span class="ch-name">{cur.name.toLowerCase()}</span>
            <span class="ch-sub">· {current === "general" ? members.length : cur.members.length} в группе</span>
          </div>
          <div class="pill">
            <svg aria-hidden="true" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><rect x="3" y="11" width="18" height="11" rx="2"></rect><path d="M7 11V7a5 5 0 0 1 10 0v4"></path></svg>
            Только по приглашению
          </div>
        </div>

        <div class="msgs" bind:this={msgsEl}>
          {#if messages.length === 0}
            <div class="empty">
              {#if peers.length === 0}
                Пока тут пусто. Нажми «Пригласить друга по коду» слева, отправь код другу или вставь его код.
              {:else}
                Напиши что-нибудь. Чтобы говорить, зажми V.
              {/if}
            </div>
          {/if}
          {#each messages as msg, i (msg.id)}
            {#if i === 0 || dayLabel(messages[i - 1].ts) !== dayLabel(msg.ts)}
              <div class="day">{dayLabel(msg.ts)}</div>
            {/if}
            <div class="msg">
              <div class="msg-ava" style:background={msg.mine ? "var(--accent)" : colorFor(msg.from)} style:color={msg.mine ? "var(--on-accent)" : "#fff"}>{(msg.nick || "?")[0]}</div>
              <div class="m-text">
                <div class="msg-meta"><span class="msg-name">{msg.nick}</span><span class="msg-time">{time(msg.ts)}</span></div>
                {#if msg.text}<div class="msg-text">{msg.text}</div>{/if}
                {#each msg.attachments ?? [] as att}
                  <AttachmentView {att} group={msg.group} author={msg.from} onOpen={(src) => (viewer = src)} {say} />
                {/each}
              </div>
            </div>
          {/each}
        </div>

        <form class="composer-wrap" onsubmit={send}>
          <div class="composer">
            <label for="msg" class="sr-only">Сообщение</label>
            <input id="msg" onpaste={onPaste} bind:value={draft} placeholder="Написать в #{cur.name.toLowerCase()}" autocomplete="off" maxlength="4000" />
            <button type="button" class="c-btn gif" aria-label="Гифки" onclick={onGifButton}>GIF</button>
            <input bind:this={fileInput} type="file" multiple hidden onchange={(e) => { if (e.currentTarget.files) sendFiles(e.currentTarget.files); e.currentTarget.value = ""; }} />
            <button type="button" class="c-btn" aria-label="Прикрепить файл или картинку" title="Файл или картинка до 25 МБ (можно вставить Ctrl+V или перетащить)" disabled={sending} onclick={() => fileInput?.click()}>
              <svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><rect x="3" y="3" width="18" height="18" rx="3"></rect><circle cx="9" cy="9" r="2"></circle><path d="m21 15-5-5L5 21"></path></svg>
            </button>
            <button type="submit" class="send" aria-label="Отправить">
              <svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M22 2 11 13M22 2l-7 20-4-9-9-4z"></path></svg>
            </button>
          </div>
        </form>
      </main>
    </div>
    {/if}
  </div>

  {#if needNick}
    <div class="modal-bg">
      <form class="modal glass" onsubmit={saveNick}>
        <h2>Как тебя зовут?</h2>
        <p>Ты админ Тумана. Этот ник увидят друзья.</p>
        <!-- svelte-ignore a11y_autofocus -->
        <input class="field" bind:value={nickDraft} maxlength="24" placeholder="Ник" autofocus />
        <button class="primary" type="submit" disabled={!nickDraft.trim()}>Готово</button>
      </form>
    </div>
  {/if}

  {#if showAccess && me.admin}
    <AccessPanel {requests} {members} onClose={() => (showAccess = false)} onError={say} />
  {/if}

  {#if screaming && prankUrls.screamer}
    <div class="scream" role="presentation" onclick={closeScream}>
      {#if prank?.screamer?.mime.startsWith("video/")}
        <!-- svelte-ignore a11y_media_has_caption -->
        <video src={prankUrls.screamer} autoplay playsinline onloadeddata={(e) => (e.currentTarget.volume = 1)}></video>
      {:else}
        <img src={prankUrls.screamer} alt="" />
      {/if}
    </div>
  {/if}

  {#if showGifs}<GifPicker admin={me.admin} onPick={pickGif} onClose={() => (showGifs = false)} />{/if}

  {#if viewer}
    <div class="modal-bg viewer" role="presentation" onclick={() => (viewer = "")}>
      <img src={viewer} alt="Картинка из чата" />
    </div>
  {/if}

  {#if groupDialog}
    {@const others = members.filter((m) => !m.me && (groupDialog === "create" || !cur.members.includes(m.id)))}
    <div class="modal-bg" role="presentation" onclick={(e) => e.target === e.currentTarget && (groupDialog = null)}>
      <form class="modal glass" onsubmit={submitGroup}>
        <h2>{groupDialog === "create" ? "Новая группа" : `Позвать в «${cur.name}»`}</h2>
        {#if groupDialog === "create"}
          <p>У группы свой чат и свой голосовой канал. Позвать можно только тех, кого принял админ.</p>
          <input class="field" bind:value={groupName} maxlength="32" placeholder="Название, например CS2 пати" aria-label="Название группы" />
        {/if}
        <div class="pick">
          {#each others as m (m.id)}
            <label class="pick-row">
              <input type="checkbox" bind:checked={picked[m.id]} />
              <span class="ava sm" style:background={colorFor(m.id)}>{m.nick[0]}</span>
              {m.nick}
            </label>
          {:else}
            <p>{groupDialog === "create" ? "Пока некого звать: сначала прими друзей по коду." : "Все уже в группе."}</p>
          {/each}
        </div>
        <button class="primary" type="submit" disabled={groupDialog === "create" ? !groupName.trim() : !Object.values(picked).some(Boolean)}>
          {groupDialog === "create" ? "Создать" : "Позвать"}
        </button>
      </form>
    </div>
  {/if}

  {#if card}
    {@const live = peers.find((x) => x.id === card?.id) ?? card}
    {@const vol = volumes[live.id] ?? 1}
    <div class="modal-bg" role="presentation" onclick={(e) => e.target === e.currentTarget && (card = null)}>
      <div class="modal glass">
        <div class="card-head">
          <div class="ava big" style:background={colorFor(live.id)}>{live.nick[0]}</div>
          <div>
            <h2>{live.nick}</h2>
            <div class="m-status">
              {#if live.ping_ms != null}Пинг {live.ping_ms} мс · {live.relay ? "через релей" : "напрямую"}{#if live.voice_ms != null} · голос ≈ {live.voice_ms} мс{/if}{:else}Связь устанавливается{/if}
            </div>
          </div>
        </div>
        {#if live.game}<div class="m-status">{gameText(live.game)}</div>{/if}
        {#if live.faceit}
          {@const f = live.faceit}
          <div class="fc">
            <div class="fc-lvl" style:background={f.level >= 8 ? "#E5533D" : f.level >= 4 ? "#E9A35B" : "#7FC79A"}>{f.level}</div>
            <div class="grow">
              <div class="fc-elo">{f.elo} Elo{#if f.delta != null}<span class:up={f.delta > 0} class:down={f.delta < 0}> {f.delta > 0 ? "+" : ""}{f.delta}</span>{/if}</div>
              <div class="m-status">FACEIT · {f.nick}</div>
            </div>
            <div class="fc-last" aria-label="Последние матчи">
              {#each f.last5 as w}<span class:w>{w ? "В" : "П"}</span>{/each}
            </div>
          </div>
        {/if}
        <div class="range-head"><label for="vol">Громкость для меня</label><span>{Math.round(vol * 100)}%</span></div>
        <input id="vol" type="range" min="0" max="200" step="5" value={Math.round(vol * 100)} oninput={(e) => setVolume(live.id, +e.currentTarget.value / 100)} />
        <div class="card-btns">
          <button class="primary" onclick={() => setVolume(live.id, vol === 0 ? 1 : 0)}>{vol === 0 ? "Включить звук" : "Заглушить"}</button>
          {#if vol !== 1 && vol !== 0}<button class="primary soft" onclick={() => setVolume(live.id, 1)}>Сбросить до 100%</button>{/if}
        </div>
        {#if spatialOn}
          <div class="range-head"><span>Откуда звучит</span><span>{positions[live.id] != null && positions[live.id] < 8 ? DIRS[positions[live.id]] : "По центру"}</span></div>
          <div class="compass" role="group" aria-label="Откуда звучит {live.nick}">
            {#each DIRS as d, i}
              <button class="dir" class:on={positions[live.id] === i} style:transform={`rotate(${i * 45}deg) translateY(-62px) rotate(${-i * 45}deg)`} title={d} aria-label={d} onclick={() => setPos(live.id, i)}></button>
            {/each}
            <button class="center" class:on={positions[live.id] == null || positions[live.id] >= 8} title="По центру" onclick={() => setPos(live.id, 255)}>Ты</button>
          </div>
        {/if}
        <p>Это меняет звук только у тебя, {live.nick} ничего не заметит.</p>
      </div>
    </div>
  {/if}

  {#if showSettings}
    <Settings
      bind:tab={settingsTab}
      admin={me.admin}
      {nick}
      {openMic}
      onVoiceMode={(v) => { openMic = v; applyVoice(); }}
      onClose={() => (showSettings = false)}
      onSplash={() => { showSettings = false; showSplash = true; }}
      {say}
    />
  {/if}

  {#if toast}<div class="toast" role="status">{toast}</div>{/if}

  <Updater />

  {#if showSplash}<Splash onDone={() => (showSplash = false)} />{/if}
</div>

<style>
  .app {
    position: relative;
    width: 100vw;
    height: 100vh;
    overflow: hidden;
  }
  .bg {
    position: absolute;
    inset: 0;
    background-image: var(--bg-image);
    background-size: cover;
    background-position: center;
  }
  .tint {
    position: absolute;
    inset: 0;
    background: var(--tint);
  }
  .shell {
    position: relative;
    height: 100%;
    display: flex;
    flex-direction: column;
    padding: 0 14px 14px;
    box-sizing: border-box;
  }
  .cols {
    flex: 1;
    min-height: 0;
    display: flex;
    gap: 12px;
  }

  /* Группы */
  .groups {
    width: 68px;
    flex-shrink: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 10px;
    padding: 14px 0;
    box-sizing: border-box;
  }
  .g-wrap {
    position: relative;
    display: flex;
    align-items: center;
  }
  .g-bar {
    position: absolute;
    left: -14px;
    width: 4px;
    border-radius: 0 4px 4px 0;
    background: var(--accent);
    transition: height 0.15s;
  }
  .g {
    position: relative;
    width: 46px;
    height: 46px;
    border-radius: 23px;
    border: 0;
    background: var(--panel);
    color: var(--text);
    font-size: 15px;
    font-weight: 800;
    transition: border-radius 0.15s;
  }
  .g.active {
    border-radius: 14px;
    background: var(--accent);
    color: var(--on-accent);
  }
  .badge {
    position: absolute;
    right: -3px;
    top: -3px;
    min-width: 18px;
    height: 18px;
    padding: 0 5px;
    box-sizing: border-box;
    border-radius: 9px;
    background: var(--danger);
    color: #fff;
    font-size: 10px;
    font-weight: 800;
    line-height: 18px;
  }
  .badge.acc {
    background: var(--accent);
    color: var(--on-accent);
  }
  .g-add {
    width: 46px;
    height: 46px;
    border-radius: 16px;
    border: 1.5px dashed var(--line2);
    background: transparent;
    color: var(--muted);
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .g-req {
    position: relative;
    width: 46px;
    height: 46px;
    border-radius: 16px;
    border: 0;
    background: var(--panel);
    color: var(--text);
    display: flex;
    align-items: center;
    justify-content: center;
  }

  /* Комната */
  .room {
    width: 290px;
    flex-shrink: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .room-head {
    padding: 22px 22px 14px;
  }
  .eyebrow,
  .day {
    font-size: 11px;
    font-weight: 700;
    letter-spacing: 0.14em;
    text-transform: uppercase;
    color: var(--muted);
  }
  h1 {
    margin: 6px 0 0;
    font-size: 26px;
    font-weight: 800;
    letter-spacing: -0.02em;
  }
  .room-stat {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-top: 10px;
    font-size: 12px;
    color: var(--muted);
  }
  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--ok);
  }
  .members {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 4px 12px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .member {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 9px 10px;
    border-radius: 14px;
  }
  .member.speaking {
    background: var(--row-active);
  }
  .ava {
    width: 40px;
    height: 40px;
    flex-shrink: 0;
    border-radius: 50%;
    display: flex;
    align-items: center;
    justify-content: center;
    font-weight: 700;
    font-size: 15px;
    color: #fff;
  }
  .member.speaking .ava {
    box-shadow:
      0 0 0 2px var(--ring-gap),
      0 0 0 4px var(--accent);
  }
  .m-text {
    flex: 1;
    min-width: 0;
  }
  .m-name {
    font-size: 14px;
    font-weight: 600;
  }
  .m-status {
    font-size: 12px;
    color: var(--muted);
  }
  .eq {
    display: flex;
    align-items: end;
    gap: 2px;
    height: 14px;
  }
  .eq span {
    width: 3px;
    border-radius: 2px;
    background: var(--accent);
  }
  .invite {
    margin-top: 8px;
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 12px;
    border-radius: 14px;
    border: 1px dashed var(--line2);
    background: transparent;
    color: var(--muted);
    font-size: 13px;
    font-weight: 600;
  }
  .me {
    margin: 12px;
    padding: 10px 10px 10px 12px;
    border-radius: 16px;
    background: var(--panel);
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .me-ava {
    width: 36px;
    height: 36px;
    border-radius: 50%;
    background: var(--accent);
    display: flex;
    align-items: center;
    justify-content: center;
    color: var(--on-accent);
    font-weight: 800;
  }
  .me-name {
    font-size: 13px;
    font-weight: 700;
  }
  .me-sub {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    font-size: 11px;
    color: var(--muted);
  }
  .scream {
    position: fixed;
    inset: 0;
    z-index: 500;
    background: #000;
    display: flex;
    align-items: center;
    justify-content: center;
    cursor: pointer;
  }
  .scream img,
  .scream video {
    width: 100%;
    height: 100%;
    object-fit: cover;
    animation: jump 0.18s cubic-bezier(0.2, 1.6, 0.4, 1) both;
  }
  @keyframes jump {
    from {
      transform: scale(0.4);
    }
    to {
      transform: scale(1);
    }
  }
  .chat.drag {
    outline: 2px dashed var(--accent);
    outline-offset: -8px;
  }
  .viewer {
    cursor: zoom-out;
    background: rgba(0, 0, 0, 0.75);
  }
  .viewer img {
    max-width: 90%;
    max-height: 90%;
    border-radius: 12px;
  }
  .fc {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 10px 12px;
    border-radius: 14px;
    background: var(--panel);
  }
  .fc-lvl {
    width: 36px;
    height: 36px;
    border-radius: 50%;
    display: flex;
    align-items: center;
    justify-content: center;
    color: #fff;
    font-weight: 800;
  }
  .fc-elo {
    font-weight: 800;
  }
  .fc-elo .up {
    color: var(--ok);
  }
  .fc-elo .down {
    color: var(--danger);
  }
  .fc-last {
    display: flex;
    gap: 3px;
  }
  .fc-last span {
    width: 20px;
    height: 20px;
    border-radius: 6px;
    background: color-mix(in srgb, var(--danger) 70%, transparent);
    color: #fff;
    font-size: 10px;
    font-weight: 800;
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .fc-last span.w {
    background: color-mix(in srgb, var(--ok) 80%, transparent);
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
  .join-voice.soft {
    background: var(--panel);
    color: var(--text);
  }
  .compass {
    position: relative;
    width: 160px;
    height: 160px;
    margin: 4px auto 0;
    border-radius: 50%;
    border: 1px dashed var(--line2);
  }
  .dir,
  .center {
    position: absolute;
    left: 50%;
    top: 50%;
    border: 0;
    cursor: pointer;
  }
  .dir {
    width: 22px;
    height: 22px;
    margin: -11px 0 0 -11px;
    border-radius: 50%;
    background: var(--panel);
    box-shadow: inset 0 0 0 1px var(--line2);
  }
  .center {
    width: 44px;
    height: 44px;
    margin: -22px 0 0 -22px;
    border-radius: 50%;
    background: var(--panel);
    color: var(--muted);
    font-size: 11px;
    font-weight: 700;
  }
  .dir.on,
  .center.on {
    background: var(--accent);
    color: var(--on-accent);
  }
  .join-voice {
    margin-top: 12px;
    width: 100%;
    height: 38px;
    border: 0;
    border-radius: 12px;
    background: var(--accent);
    color: var(--on-accent);
    font-weight: 800;
    font-size: 13px;
  }
  .member.away {
    opacity: 0.6;
  }
  .hang:disabled {
    opacity: 0.35;
    cursor: default;
  }
  .pick {
    display: flex;
    flex-direction: column;
    gap: 4px;
    max-height: 260px;
    overflow: auto;
  }
  .pick-row {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 10px;
    border-radius: 10px;
    background: var(--panel);
    font-size: 14px;
    font-weight: 600;
    cursor: pointer;
    accent-color: var(--accent);
  }
  .ava.sm {
    width: 26px;
    height: 26px;
    font-size: 12px;
  }
  .as-btn {
    width: 100%;
    border: 0;
    background: transparent;
    color: inherit;
    text-align: left;
    font: inherit;
  }
  .as-btn:hover {
    background: var(--row-active);
  }
  .card-head {
    display: flex;
    align-items: center;
    gap: 14px;
    margin-bottom: 6px;
  }
  .ava.big {
    width: 52px;
    height: 52px;
    font-size: 20px;
  }
  .range-head {
    display: flex;
    justify-content: space-between;
    margin-top: 10px;
    font-size: 13px;
    font-weight: 600;
  }
  .range-head span {
    color: var(--muted);
  }
  input[type="range"] {
    width: 100%;
    accent-color: var(--accent);
  }
  .card-btns {
    display: flex;
    gap: 8px;
  }
  .card-btns .primary {
    flex: 1;
  }
  .primary.soft {
    background: var(--panel);
    color: var(--text);
  }
  .hang {
    background: var(--danger);
    color: #fff;
  }
  .hang:hover {
    background: var(--danger);
    opacity: 0.85;
  }

  /* Чат */
  .chat {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .chat-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 18px 24px;
    border-bottom: 1px solid var(--line);
  }
  .ch-title {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .ch-name {
    font-size: 16px;
    font-weight: 700;
  }
  .ch-sub {
    font-size: 13px;
    color: var(--muted);
  }
  .pill {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 12px;
    border-radius: 999px;
    background: var(--panel);
    font-size: 12px;
    color: var(--muted);
  }
  .msgs {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 20px 24px;
    display: flex;
    flex-direction: column;
    gap: 18px;
    user-select: text;
  }
  .msgs > :first-child {
    margin-top: auto;
  }
  .day {
    align-self: center;
  }
  .msg {
    display: flex;
    gap: 12px;
  }
  .msg-ava {
    width: 36px;
    height: 36px;
    flex-shrink: 0;
    border-radius: 50%;
    display: flex;
    align-items: center;
    justify-content: center;
    font-weight: 700;
    font-size: 14px;
    color: #fff;
  }
  .msg-meta {
    display: flex;
    align-items: baseline;
    gap: 8px;
  }
  .msg-name {
    font-size: 14px;
    font-weight: 700;
  }
  .msg-time {
    font-size: 11px;
    color: var(--muted);
  }
  .msg-text {
    margin-top: 3px;
    font-size: 14px;
    line-height: 1.5;
    color: var(--text2);
    overflow-wrap: anywhere;
  }
  .composer-wrap {
    padding: 0 20px 20px;
  }
  .composer {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 6px 6px 16px;
    border-radius: 16px;
    background: var(--panel);
    border: 1px solid var(--line);
  }
  .composer input {
    flex: 1;
    min-width: 0;
    border: 0;
    background: transparent;
    outline: none;
    font-size: 14px;
    color: var(--text);
    padding: 10px 0;
  }
  .c-btn {
    width: 40px;
    height: 40px;
    border-radius: 12px;
    border: 0;
    background: transparent;
    color: var(--muted);
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .c-btn.gif {
    width: auto;
    padding: 0 10px;
    font-size: 12px;
    font-weight: 800;
    letter-spacing: 0.04em;
  }
  .send {
    width: 44px;
    height: 44px;
    border-radius: 12px;
    border: 0;
    background: var(--accent);
    color: var(--on-accent);
    display: flex;
    align-items: center;
    justify-content: center;
  }

  .me-open {
    border: 0;
    background: transparent;
    color: inherit;
    text-align: left;
    padding: 0;
  }
  .icon-btn.off {
    color: var(--danger);
  }
  .empty {
    align-self: center;
    max-width: 360px;
    text-align: center;
    font-size: 14px;
    line-height: 1.5;
    color: var(--muted);
  }
  .modal-bg {
    position: absolute;
    inset: 0;
    background: rgba(0, 0, 0, 0.35);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 10;
  }
  .modal {
    width: 340px;
    padding: 26px;
    display: flex;
    flex-direction: column;
    gap: 10px;
    background: var(--glass);
  }
  h2 {
    margin: 0;
    font-size: 22px;
    font-weight: 800;
  }
  .modal p {
    margin: 0 0 6px;
    font-size: 13px;
    line-height: 1.5;
    color: var(--muted);
  }
  .field {
    padding: 12px 14px;
    border-radius: 12px;
    border: 1px solid var(--line);
    background: var(--panel);
    color: var(--text);
    font-size: 14px;
    outline: none;
  }
  .field:focus {
    border-color: var(--accent);
  }
  .primary {
    height: 44px;
    border-radius: 12px;
    border: 0;
    background: var(--accent);
    color: var(--on-accent);
    font-weight: 800;
    font-size: 14px;
  }
  .primary:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .toast {
    position: absolute;
    left: 50%;
    bottom: 28px;
    transform: translateX(-50%);
    padding: 12px 18px;
    border-radius: 14px;
    background: var(--glass);
    backdrop-filter: blur(var(--blur));
    border: 1px solid var(--line);
    font-size: 13px;
    font-weight: 600;
    z-index: 20;
  }
</style>