<script lang="ts">
  // Настройки: Фон (макет Backgrounds), Свой стиль (макет Customize), Звук и профиль.
  // Панель справа: всё, что меняешь, сразу видно на самом приложении слева.
  import { invoke } from "@tauri-apps/api/core";
  import { onMount } from "svelte";
  import {
    ACCENTS,
    BACKGROUNDS,
    FONTS,
    SCALES,
    exportTheme,
    importTheme,
    reset,
    setCustomBackground,
    theme,
    update,
  } from "./theme.svelte";

  type Tab = "bg" | "style" | "audio";
  type Devices = { inputs: string[]; outputs: string[] };

  let {
    tab = $bindable("bg"),
    admin,
    nick,
    openMic,
    onVoiceMode,
    onClose,
    onSplash,
    say,
  }: {
    tab?: Tab;
    admin: boolean;
    nick: string;
    openMic: boolean;
    onVoiceMode: (open: boolean) => void;
    onClose: () => void;
    onSplash: () => void;
    say: (m: string) => void;
  } = $props();

  const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
  const t = $derived(theme.t);

  // ---------- Фон ----------
  let fileInput: HTMLInputElement | undefined = $state();
  async function pickPhoto(e: Event) {
    const f = (e.target as HTMLInputElement).files?.[0];
    if (!f) return;
    try {
      await setCustomBackground(f);
    } catch (err) {
      say(err instanceof Error ? err.message : String(err));
    }
    (e.target as HTMLInputElement).value = "";
  }

  // ---------- Свой стиль: файл темы ----------
  let withBg = $state(true);
  async function doExport() {
    try {
      const { save } = await import("@tauri-apps/plugin-dialog");
      const path = await save({ defaultPath: "моя тема.tuman-theme", filters: [{ name: "Тема Тумана", extensions: ["tuman-theme"] }] });
      if (!path) return;
      await invoke("write_theme_file", { path, contents: await exportTheme(withBg) });
      say("Тема сохранена");
    } catch (err) {
      say(String(err));
    }
  }
  async function doImport() {
    try {
      const { open } = await import("@tauri-apps/plugin-dialog");
      const path = await open({ multiple: false, filters: [{ name: "Тема Тумана", extensions: ["tuman-theme"] }] });
      if (!path || Array.isArray(path)) return;
      await importTheme(await invoke<string>("read_theme_file", { path }));
      say("Тема загружена");
    } catch (err) {
      say(err instanceof Error ? err.message : String(err));
    }
  }

  // ---------- Звук и профиль ----------
  let devices: Devices = $state({ inputs: [], outputs: [] });
  let inputDev = $state("");
  let outputDev = $state("");
  let nickDraft = $state("");
  let noise = $state("mid");
  let latency = $state("min");
  // Клавиши и звуки событий
  type Binds = { ptt: string | null; mute: string | null; deafen: string | null; clip: string | null; summon: string | null };
  let binds: Binds = $state({ ptt: "V", mute: null, deafen: null, clip: "F8", summon: "F9" });
  let allKeys: string[] = $state([]);
  let cueFiles: string[] = $state([]);
  const ACTIONS: [keyof Binds, string][] = [
    ["ptt", "Говорить (зажать)"],
    ["mute", "Выключить / включить микрофон"],
    ["deafen", "Выключить / включить звук"],
    ["clip", "Сохранить клип"],
    ["summon", "Позвать группу"],
  ];
  const CUES: [string, string][] = [
    ["join", "Кто-то зашёл в голос"],
    ["leave", "Кто-то вышел из голоса"],
    ["mute", "Микрофон выключен"],
    ["unmute", "Микрофон включён"],
    ["deafen", "Звук выключен"],
    ["undeafen", "Звук включён"],
  ];
  const keyName = (k: string) => (k === "Mouse4" ? "Мышь: боковая назад" : k === "Mouse5" ? "Мышь: боковая вперёд" : k.startsWith("Num") ? "Цифра " + k.slice(3) + " (справа)" : k);
  async function setBind(action: keyof Binds, key: string) {
    const next = { ...binds, [action]: key || null };
    // Одна клавиша = одно действие: у другого действия она снимается.
    for (const [a] of ACTIONS) if (a !== action && key && next[a] === key) next[a] = null;
    binds = await invoke<Binds>("set_binds", { binds: next });
  }
  let cueInput: HTMLInputElement | undefined = $state();
  let cueFor = "";
  async function pickCue(e: Event) {
    const f = (e.target as HTMLInputElement).files?.[0];
    (e.target as HTMLInputElement).value = "";
    if (!f) return;
    try {
      await invoke("set_cue_file", new Uint8Array(await f.arrayBuffer()), { headers: { "x-cue": cueFor, "x-name": encodeURIComponent(f.name) } });
      if (!cueFiles.includes(cueFor)) cueFiles = [...cueFiles, cueFor];
      invoke("test_cue", { id: cueFor });
    } catch (err) {
      say(String(err));
    }
  }
  async function clearCue(id: string) {
    await invoke("clear_cue_file", { id });
    cueFiles = cueFiles.filter((x) => x !== id);
  }
  let agc = $state(true);
  let cues = $state(true);
  let level = $state(0);
  let bugText = $state("");
  let bugBusy = $state(false);
  async function saveVoiceExtras() {
    if (inTauri) await invoke("set_voice_extras", { agc, cues });
  }
  async function sendBug() {
    bugBusy = true;
    try {
      await invoke("report_bug", { text: bugText });
      bugText = "";
      say("Отчёт ушёл админу, спасибо");
    } catch (err) {
      say(String(err));
    } finally {
      bugBusy = false;
    }
  }
  // Индикатор микрофона: опрашиваем, только пока открыта вкладка «Звук».
  $effect(() => {
    if (tab !== "audio" || !inTauri) return;
    const t = setInterval(async () => (level = await invoke<number>("mic_level")), 80);
    return () => clearInterval(t);
  });
  async function setLatency(mode: string) {
    latency = mode;
    if (inTauri) await invoke("set_latency", { mode });
  }
  // Шаг 11
  type Sound = { id: string; name: string; key: string | null };
  let ex = $state({ clip_secs: 30, overlay: false, spatial: false, board_volume: 0.8 });
  let sounds: Sound[] = $state([]);
  let soundKeys: string[] = $state([]);
  let soundInput: HTMLInputElement | undefined = $state();
  async function saveExtras() {
    if (inTauri) await invoke("set_extras", { clipSecs: ex.clip_secs, overlay: ex.overlay, spatial: ex.spatial, boardVolume: ex.board_volume });
  }
  async function addSound(e: Event) {
    const f = (e.target as HTMLInputElement).files?.[0];
    (e.target as HTMLInputElement).value = "";
    if (!f) return;
    try {
      const s = await invoke<Sound>("add_sound", new Uint8Array(await f.arrayBuffer()), { headers: { "x-name": encodeURIComponent(f.name) } });
      sounds.push(s);
    } catch (err) {
      say(String(err));
    }
  }
  async function setKey(s: Sound, key: string) {
    try {
      await invoke("set_sound_key", { id: s.id, key: key || null });
      sounds = sounds.map((x) => (x.id === s.id ? { ...x, key: key || null } : x.key === key && key ? { ...x, key: null } : x));
    } catch (err) {
      say(String(err));
    }
  }
  async function removeSound(s: Sound) {
    await invoke("remove_sound", { id: s.id });
    sounds = sounds.filter((x) => x.id !== s.id);
  }
  // FACEIT
  type Fc = { nick: string; level: number; elo: number; delta: number | null; last5: boolean[] };
  let fcNick = $state("");
  let fcKeySet = $state(false);
  let fcKey = $state("");
  let fcStats: Fc | null = $state(null);
  async function saveFcNick() {
    try {
      await invoke("set_faceit_nick", { nick: fcNick });
      say(fcNick ? "Ник FACEIT сохранён, обновляю статистику" : "FACEIT отключён");
    } catch (err) {
      say(String(err));
    }
  }
  async function saveFcKey() {
    try {
      await invoke("set_faceit_key", { key: fcKey });
      fcKeySet = !!fcKey.trim();
      fcKey = "";
      say("Ключ FACEIT сохранён и отправлен друзьям");
    } catch (err) {
      say(String(err));
    }
  }
  let gameMode = $state(true);
  let unloadIdle = $state(true);
  let closeToTray = $state(true);
  let playing: { name: string } | null = $state(null);
  async function saveGame() {
    if (inTauri) await invoke("set_game_settings", { gameMode, unloadIdle, closeToTray });
  }
  let testState = $state("");

  async function setNoise(level: string) {
    noise = level;
    if (inTauri) await invoke("set_noise", { level });
  }
  async function micTest() {
    await invoke("mic_test");
    testState = "recording";
    const tick = setInterval(async () => {
      testState = await invoke<string>("mic_test_state");
      if (!testState) clearInterval(tick);
    }, 250);
  }

  onMount(async () => {
    if (!inTauri) return;
    devices = await invoke<Devices>("list_devices");
    const me = await invoke<{ input: string | null; output: string | null; noise: string; latency: string; agc: boolean; cues: boolean }>("get_me");
    latency = me.latency;
    const b = await invoke<{ binds: Binds; keys: string[]; cue_files: string[] }>("get_binds");
    binds = b.binds;
    allKeys = b.keys;
    cueFiles = b.cue_files;
    agc = me.agc;
    cues = me.cues;
    inputDev = me.input ?? "";
    outputDev = me.output ?? "";
    noise = me.noise;
    const g = await invoke<{ game_mode: boolean; unload_idle: boolean; close_to_tray: boolean; playing: { name: string } | null }>("get_game_settings");
    gameMode = g.game_mode;
    unloadIdle = g.unload_idle;
    closeToTray = g.close_to_tray;
    playing = g.playing;
    const e = await invoke<typeof ex & { sounds: Sound[]; sound_keys: string[] }>("get_extras");
    ex = { clip_secs: e.clip_secs, overlay: e.overlay, spatial: e.spatial, board_volume: e.board_volume };
    sounds = e.sounds;
    const fc = await invoke<{ nick: string; key_set: boolean; stats: Fc | null }>("get_faceit");
    fcNick = fc.nick;
    fcKeySet = fc.key_set;
    fcStats = fc.stats;
    soundKeys = e.sound_keys;
  });

  async function applyDevices() {
    try {
      await invoke("set_devices", { input: inputDev || null, output: outputDev || null });
      say("Устройства переключены");
    } catch (err) {
      say(String(err));
    }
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

  const isPreset = $derived(ACCENTS.some((a) => a.color === t.accent));
  const currentAccent = $derived(t.accent ?? (theme.dark ? "#E9A35B" : "#B4691F"));
  const transpShown = $derived(t.transp ?? (theme.dark ? 38 : 28));
</script>

<div class="drawer-bg" role="presentation" onclick={(e) => e.target === e.currentTarget && onClose()}>
  <aside class="drawer glass" aria-label="Настройки">
    <div class="top">
      <div>
        <div class="eyebrow">Настройки</div>
        <h2>{tab === "bg" ? "Оформление" : tab === "style" ? "Свой стиль" : "Звук и профиль"}</h2>
      </div>
      <button class="x" aria-label="Закрыть настройки" onclick={onClose}>
        <svg aria-hidden="true" width="14" height="14" viewBox="0 0 12 12"><path d="M1.5 1.5l9 9M10.5 1.5l-9 9" stroke="currentColor" stroke-width="1.5"></path></svg>
      </button>
    </div>

    <div class="tabs" role="tablist">
      <button role="tab" aria-selected={tab === "bg"} class:on={tab === "bg"} onclick={() => (tab = "bg")}>Фон</button>
      <button role="tab" aria-selected={tab === "style"} class:on={tab === "style"} onclick={() => (tab = "style")}>Свой стиль</button>
      <button role="tab" aria-selected={tab === "audio"} class:on={tab === "audio"} onclick={() => (tab = "audio")}>Звук и профиль</button>
    </div>

    <div class="body">
      {#if tab === "bg"}
        <div class="label">Фон</div>
        <div class="bgs">
          {#each BACKGROUNDS as b}
            <button
              class="bg-tile"
              class:sel={t.bg === b.id || (t.bg === "auto" && b.id === (theme.dark ? "1" : "5"))}
              style:background-image={`url(/backgrounds/${b.file})`}
              aria-label={b.label}
              onclick={() => update({ bg: b.id })}
            >
              <span>{b.label}</span>
            </button>
          {/each}
          <button
            class="bg-tile own"
            class:sel={t.bg === "custom"}
            style:background-image={theme.customBgUrl ? `url(${theme.customBgUrl})` : "none"}
            onclick={() => (theme.customBgUrl && t.bg !== "custom" ? update({ bg: "custom" }) : fileInput?.click())}
          >
            <span>Своё фото</span>
            <small>Хранится только у тебя</small>
          </button>
        </div>
        {#if theme.customBgUrl}
          <button class="link" onclick={() => fileInput?.click()}>Выбрать другое фото или гифку</button>
        {/if}
        <input bind:this={fileInput} type="file" accept="image/jpeg,image/png,image/gif,image/webp" hidden onchange={pickPhoto} />

        <div class="label">Тема</div>
        <div class="seg">
          {#each [["auto", "Как в системе"], ["dark", "Тёмная"], ["light", "Светлая"]] as [id, label]}
            <button class:on={t.mode === id} onclick={() => update({ mode: id as "auto" | "dark" | "light" })}>{label}</button>
          {/each}
        </div>

        <div class="label">Акцент</div>
        <div class="swatches">
          {#each ACCENTS as a}
            <button class="sw" class:sel={t.accent === a.color} style:background={a.color} aria-label={a.label} title={a.label} onclick={() => update({ accent: a.color })}></button>
          {/each}
          <label class="sw custom" class:sel={t.accent && !isPreset} title="Свой цвет">
            <input type="color" aria-label="Выбрать свой цвет" value={currentAccent} oninput={(e) => update({ accent: e.currentTarget.value })} />
          </label>
        </div>
        <div class="hint">Сейчас: {currentAccent}{t.accent ? "" : " (по умолчанию)"}</div>

        <div class="range-head"><label for="op">Прозрачность панелей</label><span>{transpShown}%</span></div>
        <input id="op" type="range" min="0" max="90" value={transpShown} oninput={(e) => update({ transp: +e.currentTarget.value })} />

        <div class="range-head"><label for="bl">Размытие фона</label><span>{t.blur === 0 ? "Выкл" : t.blur + " px"}</span></div>
        <input id="bl" type="range" min="0" max="40" value={t.blur} oninput={(e) => update({ blur: +e.currentTarget.value })} />
        <div class="hint">Размытие нагружает видеокарту, только пока окно открыто. В игре окно Тумана закрывается целиком.</div>

        <div class="label">Заставка при запуске</div>
        <div class="row">
          <label class="check grow"><input type="checkbox" checked={t.splash} onchange={(e) => update({ splash: e.currentTarget.checked })} /> Туман и логотип, около 3 секунд</label>
          <button class="btn" onclick={onSplash}>Показать сейчас</button>
        </div>
      {:else if tab === "style"}
        <div class="colors">
          {#each [["accent", "Акцент", currentAccent], ["panel", "Панели", t.panel ?? (theme.dark ? "#0E1317" : "#FAFBF9")], ["text", "Текст", t.text ?? (theme.dark ? "#F1F2EE" : "#172024")]] as [key, label, value]}
            <div class="color-row">
              <span class="grow">{label}</span>
              <label class="chip-color">
                <span class="dot" style:background={value}></span>
                {value.toUpperCase()}
                <input type="color" aria-label={label} {value} oninput={(e) => update({ [key]: e.currentTarget.value })} />
              </label>
              {#if t[key as "accent" | "panel" | "text"]}
                <button class="mini" title="Вернуть как было" onclick={() => update({ [key]: null })}>×</button>
              {/if}
            </div>
          {/each}
        </div>

        <div class="label">Шрифт</div>
        <div class="fonts">
          {#each FONTS as f}
            <button class:on={t.font === f.id} style:font-family={f.css} onclick={() => update({ font: f.id })}>{f.label}</button>
          {/each}
        </div>

        <div class="label">Размер интерфейса</div>
        <div class="seg">
          {#each SCALES as s}
            <button class:on={t.scale === s} onclick={() => update({ scale: s })}>{s}%</button>
          {/each}
        </div>

        <div class="range-head"><label for="rad">Скругление</label><span>{t.radius} px</span></div>
        <input id="rad" type="range" min="6" max="28" value={t.radius} oninput={(e) => update({ radius: +e.currentTarget.value })} />

        <div class="label">Поделиться темой</div>
        <label class="check"><input type="checkbox" bind:checked={withBg} /> Вложить своё фото фона в файл</label>
        <div class="row">
          <button class="btn" onclick={doExport} disabled={!inTauri}>Экспорт темы в файл</button>
          <button class="btn" onclick={doImport} disabled={!inTauri}>Импорт темы от друга</button>
        </div>
      {:else}
        <div class="label">Ник</div>
        {#if admin}
          <form class="row" onsubmit={saveNick}>
            <input class="field" bind:value={nickDraft} maxlength="24" placeholder={nick} aria-label="Новый ник" />
            <button class="btn acc" type="submit" disabled={!nickDraft.trim() || nickDraft.trim() === nick}>Сменить</button>
          </form>
        {:else}
          <div class="hint">{nick}. Сменить ник может админ.</div>
        {/if}

        <label class="label" for="fc">FACEIT</label>
        <div class="row">
          <input id="fc" class="field" bind:value={fcNick} maxlength="32" placeholder="Твой ник на FACEIT" />
          <button class="btn" onclick={saveFcNick}>Сохранить</button>
        </div>
        {#if fcStats}
          <div class="hint">Уровень {fcStats.level} · {fcStats.elo} Elo{fcStats.delta != null ? ` · ${fcStats.delta > 0 ? "+" : ""}${fcStats.delta} за матч` : ""} · {fcStats.last5.map((w) => (w ? "В" : "П")).join(" ")}</div>
        {/if}
        {#if admin}
          <div class="row" style="margin-top:8px">
            <input class="field" type="password" bind:value={fcKey} placeholder={fcKeySet ? "Ключ FACEIT задан, можно заменить" : "Ключ FACEIT Data API"} autocomplete="off" />
            <button class="btn" disabled={!fcKey.trim()} onclick={saveFcKey}>Задать ключ</button>
          </div>
          <div class="hint">Ключ бесплатный: developers.faceit.com, раздел App Studio, создать приложение и взять Server side API key. Ты вписываешь его один раз, друзьям он придёт сам.</div>
        {:else if !fcKeySet}
          <div class="hint">Статистика появится, когда админ впишет ключ FACEIT.</div>
        {/if}

        <label class="label" for="in-dev">Микрофон</label>
        <div class="meter" aria-label="Громкость микрофона"><span style:width="{Math.round(level * 100)}%"></span></div>
        <select id="in-dev" class="field" bind:value={inputDev} onchange={applyDevices}>
          <option value="">Как в системе</option>
          {#each devices.inputs as d}<option value={d}>{d}</option>{/each}
        </select>
        <label class="label" for="out-dev">Наушники или колонки</label>
        <select id="out-dev" class="field" bind:value={outputDev} onchange={applyDevices}>
          <option value="">Как в системе</option>
          {#each devices.outputs as d}<option value={d}>{d}</option>{/each}
        </select>

        <div class="label">Режим микрофона</div>
        <div class="seg">
          <button class:on={!openMic} onclick={() => onVoiceMode(false)}>Push-to-talk (V)</button>
          <button class:on={openMic} onclick={() => onVoiceMode(true)}>По голосу</button>
        </div>
        <div class="hint">
          {openMic ? "Микрофон включается сам, когда ты говоришь. Шум вентилятора и клавиатуры его не включает." : "Говоришь, пока держишь V. Буква В/М при этом печатается как обычно."}
        </div>

        <div class="label">Задержка голоса</div>
        <div class="seg">
          {#each [["min", "Минимальная"], ["normal", "Обычная"], ["stable", "Устойчивая"]] as [id, label]}
            <button class:on={latency === id} onclick={() => setLatency(id)}>{label}</button>
          {/each}
        </div>
        <div class="hint">
          {latency === "min"
            ? "Как в TeamSpeak: голос доходит почти сразу. Если у друга плохой интернет, звук может похрипывать: тогда выбери «Обычная»."
            : latency === "normal"
              ? "Чуть больше запас и защита от потерь пакетов. Для обычного домашнего интернета."
              : "Для плохого или мобильного интернета: задержка больше, зато без рывков."}
          Шумодав добавляет 10 мс: в режиме «Минимальная» его можно выключить, если микрофон и так тихий.
        </div>

        <div class="label">Шумодав</div>
        <div class="seg">
          {#each [["off", "Выкл"], ["low", "Слабый"], ["mid", "Средний"], ["high", "Сильный"]] as [id, label]}
            <button class:on={noise === id} onclick={() => setNoise(id)}>{label}</button>
          {/each}
        </div>
        <div class="hint">Убирает вентилятор, клавиатуру, шум улицы. Сильный может немного «срезать» тихий голос.</div>

        <label class="check"><input type="checkbox" bind:checked={agc} onchange={saveVoiceExtras} /> Автогромкость: подтягивать тихий микрофон</label>
        <label class="check"><input type="checkbox" bind:checked={cues} onchange={saveVoiceExtras} /> Звуки: кто зашёл и вышел, микрофон вкл/выкл</label>

        <div class="label">Проверить себя</div>
        <div class="row">
          <button class="btn acc" onclick={micTest} disabled={!inTauri || !!testState}>
            {testState === "recording" ? "Говори... (3 сек)" : testState === "playing" ? "Слушай себя" : "Проверить себя"}
          </button>
        </div>
        <div class="hint">Запишет 3 секунды и проиграет так, как тебя слышат друзья. Друзьям в это время ничего не уходит.</div>

        <div class="label">Игры</div>
        <label class="check"><input type="checkbox" bind:checked={gameMode} onchange={saveGame} /> Игровой режим: в игре окно Тумана закрывается целиком</label>
        <label class="check"><input type="checkbox" bind:checked={unloadIdle} onchange={saveGame} /> Освобождать память, когда Туман минуту свёрнут в трей</label>

        <div class="label">Что-то не работает?</div>
        <textarea class="field" rows="2" bind:value={bugText} placeholder="Коротко: что случилось и когда"></textarea>
        <div class="row">
          <button class="btn" disabled={!inTauri || bugBusy} onclick={sendBug}>{bugBusy ? "Отправляю..." : "Сообщить о баге"}</button>
        </div>
        <div class="hint">Админу уйдёт твой комментарий и журнал Тумана за сегодня и вчера (без переписки и без звука).</div>

        <div class="label">Окно</div>
        <label class="check"><input type="checkbox" bind:checked={closeToTray} onchange={saveGame} /> Крестик сворачивает Туман в трей (голос продолжает работать)</label>
        <div class="hint">Если выключить, крестик закрывает Туман совсем, и друзья тебя не слышат.</div>
        <div class="row">
          <button class="btn danger" onclick={() => invoke("exit_app")} disabled={!inTauri}>Выйти из Тумана</button>
        </div>
        <div class="hint">
          Голос, клавиша V и трей работают всегда. Окно вернётся по клику на значок в трее или само после игры.
          {playing ? `Сейчас: ${playing.name}.` : ""}
        </div>

        <div class="label">Горячие клавиши</div>
        {#each ACTIONS as [a, label]}
          <div class="snd">
            <span class="grow">{label}</span>
            <select class="keysel" value={binds[a] ?? ""} onchange={(e) => setBind(a, e.currentTarget.value)} aria-label={label}>
              <option value="">нет</option>
              {#each allKeys as k}<option value={k}>{keyName(k)}</option>{/each}
            </select>
          </div>
        {/each}
        <div class="hint">Клавиши не перехватываются: игра и другие программы их тоже получают. Боковые кнопки мыши удобны, как в TeamSpeak.</div>

        <div class="label">Звуки событий</div>
        <input bind:this={cueInput} type="file" accept=".mp3,.wav,.ogg,audio/*" hidden onchange={pickCue} />
        {#each CUES as [id, label]}
          <div class="snd">
            <button class="mini play" title="Послушать" onclick={() => invoke("test_cue", { id })}>▶</button>
            <span class="grow">{label}{cueFiles.includes(id) ? " · свой звук" : ""}</span>
            <button class="btn small-btn" onclick={() => { cueFor = id; cueInput?.click(); }}>Свой файл</button>
            {#if cueFiles.includes(id)}<button class="mini" title="Вернуть стандартный" onclick={() => clearCue(id)}>×</button>{/if}
          </div>
        {/each}
        <div class="hint">Их слышишь только ты. Можно поставить свою запись голосом, например «Микрофон выключен», mp3/wav/ogg до 5 секунд.</div>

        <div class="label">Клипы (F8)</div>
        <div class="seg">
          {#each [15, 30, 60] as sec}
            <button class:on={ex.clip_secs === sec} onclick={() => { ex.clip_secs = sec; saveExtras(); }}>{sec} сек</button>
          {/each}
        </div>
        <div class="row">
          <button class="btn" onclick={() => invoke("save_clip")} disabled={!inTauri}>Сохранить клип сейчас</button>
        </div>
        <div class="hint">Туман помнит последние секунды голоса всей комнаты, пока ты в голосе. Клип сохраняется только у тебя, в папку Видео/Туман/Клипы (на Mac: Фильмы).</div>

        <div class="label">Поверх игры</div>
        <label class="check"><input type="checkbox" bind:checked={ex.overlay} onchange={saveExtras} /> Оверлей «кто говорит» в левом верхнем углу</label>
        <div class="hint">Оверлей держит отдельное маленькое окно, это плюс 30–50 МБ памяти. В CS2 ставь режим «Полноэкранный в окне», иначе окна поверх игры не видны.</div>

        <div class="label">Объёмный звук</div>
        <label class="check"><input type="checkbox" bind:checked={ex.spatial} onchange={saveExtras} /> Расставить друзей вокруг себя</label>
        <div class="hint">Откуда звучит друг, выбирается в его карточке (клик по другу). Нужны наушники.</div>

        <div class="label">Саундборд · {sounds.length} из 12</div>
        {#each sounds as snd (snd.id)}
          <div class="snd">
            <button class="mini play" title="Проиграть" onclick={() => invoke("play_sound", { id: snd.id }).catch((e) => say(String(e)))}>▶</button>
            <span class="grow">{snd.name}</span>
            <select class="keysel" value={snd.key ?? ""} onchange={(e) => setKey(snd, e.currentTarget.value)} aria-label="Клавиша для звука">
              <option value="">без клавиши</option>
              {#each soundKeys as k}<option value={k}>{k}</option>{/each}
            </select>
            <button class="mini" title="Удалить" onclick={() => removeSound(snd)}>×</button>
          </div>
        {/each}
        <input bind:this={soundInput} type="file" accept=".mp3,.wav,.ogg,audio/*" hidden onchange={addSound} />
        <div class="row">
          <button class="btn" disabled={!inTauri || sounds.length >= 12} onclick={() => soundInput?.click()}>Добавить звук</button>
        </div>
        <div class="range-head"><label for="bv">Громкость звуков</label><span>{Math.round(ex.board_volume * 100)}%</span></div>
        <input id="bv" type="range" min="0" max="150" step="5" value={Math.round(ex.board_volume * 100)} onchange={(e) => { ex.board_volume = +e.currentTarget.value / 100; saveExtras(); }} />
        <div class="hint">mp3, wav или ogg до 5 секунд. Звук слышат все в голосе и ты сам. Шумодав его не трогает.</div>
      {/if}
    </div>

    <div class="foot">
      <span class="hint">Оформление видишь только ты, у каждого друга своё</span>
      {#if tab !== "audio"}<button class="btn" onclick={reset}>Сбросить</button>{/if}
      <button class="btn acc" onclick={onClose}>Готово</button>
    </div>
  </aside>
</div>

<style>
  .drawer-bg {
    position: absolute;
    inset: 0;
    z-index: 10;
    display: flex;
    justify-content: flex-end;
    padding: 54px 14px 14px;
    box-sizing: border-box;
  }
  .drawer {
    width: 460px;
    display: flex;
    flex-direction: column;
    overflow: hidden;
    box-shadow: 0 20px 60px rgba(0, 0, 0, 0.35);
  }
  .top {
    display: flex;
    justify-content: space-between;
    align-items: flex-start;
    padding: 22px 22px 8px;
  }
  .eyebrow,
  .label {
    font-size: 11px;
    font-weight: 700;
    letter-spacing: 0.14em;
    text-transform: uppercase;
    color: var(--muted);
  }
  .label {
    display: block;
    margin: 18px 0 8px;
  }
  h2 {
    margin: 4px 0 0;
    font-size: 24px;
    font-weight: 800;
  }
  .x {
    width: 34px;
    height: 34px;
    border: 0;
    border-radius: 10px;
    background: var(--panel);
    color: var(--text);
  }
  .tabs {
    display: flex;
    gap: 4px;
    margin: 8px 22px 0;
    padding: 4px;
    border-radius: 12px;
    background: var(--panel);
  }
  .tabs button,
  .seg button {
    flex: 1;
    height: 34px;
    border: 0;
    border-radius: 9px;
    background: transparent;
    color: var(--muted);
    font-weight: 700;
    font-size: 13px;
  }
  .tabs button.on,
  .seg button.on {
    background: var(--accent);
    color: var(--on-accent);
  }
  .seg {
    display: flex;
    gap: 4px;
    padding: 4px;
    border-radius: 12px;
    background: var(--panel);
  }
  .body {
    flex: 1;
    overflow: auto;
    padding: 0 22px 16px;
  }
  .bgs {
    display: grid;
    grid-template-columns: repeat(4, 1fr);
    gap: 8px;
  }
  .bg-tile {
    position: relative;
    height: 74px;
    border: 0;
    border-radius: 12px;
    background-size: cover;
    background-position: center;
    background-color: var(--panel);
    box-shadow: inset 0 0 0 1px var(--line2);
    display: flex;
    flex-direction: column;
    justify-content: flex-end;
    align-items: flex-start;
    padding: 6px 8px;
    color: #fff;
    text-align: left;
  }
  .bg-tile span {
    font-size: 11px;
    font-weight: 700;
    text-shadow: 0 1px 4px rgba(0, 0, 0, 0.8);
  }
  .bg-tile small {
    font-size: 9px;
    opacity: 0.85;
    text-shadow: 0 1px 4px rgba(0, 0, 0, 0.8);
  }
  .bg-tile.own {
    grid-column: span 2;
    color: var(--text);
    border: 1.5px dashed var(--line2);
    box-shadow: none;
  }
  .bg-tile.sel {
    box-shadow:
      0 0 0 2px var(--ring-gap),
      0 0 0 4px var(--accent);
  }
  .swatches {
    display: flex;
    gap: 10px;
    flex-wrap: wrap;
  }
  .sw {
    width: 32px;
    height: 32px;
    border-radius: 50%;
    border: 0;
    box-shadow: inset 0 0 0 1px rgba(255, 255, 255, 0.2);
    position: relative;
    cursor: pointer;
  }
  .sw.sel {
    box-shadow:
      0 0 0 2px var(--ring-gap),
      0 0 0 4px var(--text);
  }
  .sw.custom {
    background: conic-gradient(#e58f7a, #e9a35b, #d6c9a8, #8fc4ae, #a9b7e8, #c49ee0, #e58f7a);
    overflow: hidden;
  }
  .sw.custom input,
  .chip-color input {
    position: absolute;
    inset: 0;
    opacity: 0;
    cursor: pointer;
    width: 100%;
    height: 100%;
  }
  .hint {
    margin-top: 6px;
    font-size: 12px;
    line-height: 1.45;
    color: var(--muted);
  }
  .range-head {
    display: flex;
    justify-content: space-between;
    margin: 18px 0 4px;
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
  .colors {
    margin-top: 16px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .color-row {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 10px 8px 14px;
    border-radius: 12px;
    background: var(--panel);
    font-size: 14px;
    font-weight: 600;
  }
  .grow {
    flex: 1;
  }
  .chip-color {
    position: relative;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 10px;
    border-radius: 9px;
    border: 1px solid var(--line);
    font-family: ui-monospace, monospace;
    font-size: 12px;
    cursor: pointer;
  }
  .dot {
    width: 16px;
    height: 16px;
    border-radius: 50%;
    box-shadow: inset 0 0 0 1px var(--line2);
  }
  .mini {
    width: 26px;
    height: 26px;
    border: 0;
    border-radius: 8px;
    background: transparent;
    color: var(--muted);
    font-size: 16px;
  }
  .fonts {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 6px;
  }
  .fonts button {
    height: 42px;
    border-radius: 10px;
    border: 1px solid var(--line);
    background: var(--panel);
    color: var(--text);
    font-size: 14px;
  }
  .fonts button.on {
    border-color: var(--accent);
    box-shadow: inset 0 0 0 1px var(--accent);
  }
  .row {
    display: flex;
    gap: 8px;
  }
  .check {
    display: flex;
    gap: 8px;
    align-items: center;
    font-size: 13px;
    margin-bottom: 10px;
    accent-color: var(--accent);
  }
  .field {
    flex: 1;
    min-width: 0;
    width: 100%;
    box-sizing: border-box;
    padding: 11px 13px;
    border-radius: 12px;
    border: 1px solid var(--line);
    background: var(--panel);
    color: var(--text);
    font-size: 14px;
    outline: none;
  }
  select.field option {
    color: #111;
  }
  .btn {
    height: 38px;
    padding: 0 14px;
    border-radius: 10px;
    border: 0;
    background: var(--panel);
    color: var(--text);
    font-weight: 700;
    font-size: 13px;
    white-space: nowrap;
  }
  .btn.danger {
    background: var(--danger);
    color: #fff;
  }
  .btn.acc {
    background: var(--accent);
    color: var(--on-accent);
  }
  .btn:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .link {
    margin-top: 8px;
    border: 0;
    background: transparent;
    color: var(--muted);
    font-size: 12px;
    font-weight: 700;
    padding: 0;
  }
  .small-btn {
    height: 28px;
    padding: 0 10px;
    font-size: 12px;
  }
  .meter {
    height: 6px;
    margin-bottom: 8px;
    border-radius: 3px;
    background: var(--panel);
    overflow: hidden;
  }
  .meter span {
    display: block;
    height: 100%;
    background: linear-gradient(90deg, var(--ok), var(--accent) 75%, var(--danger));
    transition: width 0.08s linear;
  }
  .snd {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-bottom: 6px;
    padding: 6px 8px;
    border-radius: 10px;
    background: var(--panel);
    font-size: 13px;
    font-weight: 600;
  }
  .play {
    color: var(--accent) !important;
  }
  .keysel {
    padding: 4px 6px;
    border-radius: 8px;
    border: 1px solid var(--line);
    background: transparent;
    color: var(--text);
    font-size: 12px;
  }
  .keysel option {
    color: #111;
  }
  .foot {
    display: flex;
    gap: 8px;
    align-items: center;
    padding: 14px 22px;
    border-top: 1px solid var(--line);
  }
  .foot .hint {
    flex: 1;
    margin: 0;
  }
</style>
