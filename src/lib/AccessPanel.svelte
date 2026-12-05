<script lang="ts">
  // Экран «Заявки на вход» (макет Requests.dc.html). Видит только админ.
  import { invoke } from "@tauri-apps/api/core";
  import { copyText } from "./clipboard";
  import { listen } from "@tauri-apps/api/event";
  import { onMount } from "svelte";
  import PrankDialog from "./PrankDialog.svelte";

  type Req = { id: string; nick: string; key: string; at: number };
  type Member = { id: string; nick: string; admin: boolean; online: boolean; me: boolean };

  let {
    requests,
    members,
    onClose,
    onError,
  }: { requests: Req[]; members: Member[]; onClose: () => void; onError: (m: string) => void } = $props();

  let invite = $state("");
  let copiedInvite = $state(false);
  let password = $state("");
  let adminCode = $state("");
  let copiedAdmin = $state(false);
  let confirmRevoke: Member | null = $state(null);
  // Меню друга и приколы
  let menuFor: Member | null = $state(null);
  let prankFor: { id: string; nick: string; thenAccept: boolean } | null = $state(null);
  type PrankState = { id: string; fired: boolean; auto_remove: boolean };
  let pranks: PrankState[] = $state([]);
  const prankOf = (id: string) => pranks.find((p) => p.id === id);
  onMount(() => {
    invoke<PrankState[]>("list_pranks").then((p) => (pranks = p)).catch(() => {});
    const off = listen<PrankState[]>("pranks", (e) => (pranks = e.payload));
    return () => off.then((f) => f());
  });
  async function prankDone() {
    const p = prankFor;
    prankFor = null;
    if (p?.thenAccept) await respond(p.id, true);
  }

  function ago(ts: number) {
    const m = Math.round((Date.now() - ts) / 60000);
    if (m < 1) return "только что";
    if (m < 60) return `${m} мин назад`;
    return `${Math.round(m / 60)} ч назад`;
  }

  async function act(fn: () => Promise<unknown>) {
    try {
      await fn();
    } catch (err) {
      onError(String(err));
    }
  }

  const respond = (id: string, accept: boolean) => act(() => invoke("respond", { id, accept }));
  const createInvite = () =>
    act(async () => {
      invite = await invoke<string>("create_invite");
      copiedInvite = false;
    });
  const showAdminCode = () =>
    act(async () => {
      adminCode = await invoke<string>("export_admin", { password });
      password = "";
      copiedAdmin = false;
    });
  const doRevoke = () =>
    act(async () => {
      if (confirmRevoke) await invoke("revoke", { id: confirmRevoke.id });
      confirmRevoke = null;
    });
</script>

<div class="modal-bg" role="presentation" onclick={(e) => e.target === e.currentTarget && onClose()}>
  <div class="panel glass">
    <div class="head">
      <div>
        <div class="eyebrow">Видишь только ты</div>
        <h2>Заявки на вход</h2>
        <div class="sub">Без твоего «Принять» никто не попадёт внутрь</div>
      </div>
      <button class="x" aria-label="Закрыть" onclick={onClose}>
        <svg aria-hidden="true" width="14" height="14" viewBox="0 0 12 12"><path d="M1.5 1.5l9 9M10.5 1.5l-9 9" stroke="currentColor" stroke-width="1.5"></path></svg>
      </button>
    </div>

    <div class="scroll">
      <section>
        <div class="label">Ждут ответа · {requests.length}</div>
        {#if requests.length === 0}
          <div class="empty">Новых заявок нет</div>
        {/if}
        {#each requests as r (r.id)}
          <div class="req">
            <div class="ava">{r.nick[0]}</div>
            <div class="grow">
              <div class="name">{r.nick}</div>
              <div class="meta">ключ {r.key} · {ago(r.at)}</div>
            </div>
            <button class="ghost-btn" onclick={() => respond(r.id, false)}>Отклонить</button>
            <button class="ghost-btn" title="Принять, а у него будет прикол" onclick={() => (prankFor = { id: r.id, nick: r.nick, thenAccept: true })}>С приколом</button>
            <button class="acc-btn" onclick={() => respond(r.id, true)}>Принять</button>
          </div>
        {/each}
      </section>

      <section>
        <div class="row">
          <div class="label">Есть доступ · {members.length}</div>
          <button class="acc-btn" onclick={createInvite}>Создать код приглашения</button>
        </div>
        {#if invite}
          <div class="code-box">
            <div class="code">{invite}</div>
            <button class="ghost-btn" onclick={async () => { copiedInvite = await copyText(invite); if (!copiedInvite) onError("Не вышло скопировать: выдели код мышкой и нажми Ctrl+C"); }}>
              {copiedInvite ? "Скопировано" : "Скопировать"}
            </button>
          </div>
          <div class="hint">Код одноразовый и работает 24 часа. Отправь его другу, он вставит его при первом запуске.</div>
        {/if}
        <div class="chips">
          {#each members as m (m.id)}
            <button class="chip" disabled={m.me} title={m.me ? "Это ты" : "Прикол или забрать доступ"} onclick={() => (menuFor = m)}>
              <span class="dot" class:on={m.online}></span>
              {m.nick}{m.admin ? " · админ" : ""}{m.me ? " (ты)" : ""}{prankOf(m.id) ? (prankOf(m.id)?.fired ? " · попался" : " · прикол ждёт") : ""}
            </button>
          {/each}
        </div>
        <div class="hint">Нажми на друга: прикол или забрать доступ.</div>
      </section>

      <section>
        <div class="label">Админ на другом компе</div>
        <div class="hint">
          Придумай пароль и получи код администратора. На втором компе нажми «Я администратор» и введи код и пароль.
          Храни код как ключ от квартиры: это и есть резервная копия админки.
        </div>
        <div class="code-box">
          <input class="field" type="password" placeholder="Пароль, от 6 символов" bind:value={password} autocomplete="new-password" />
          <button class="acc-btn" disabled={password.length < 6} onclick={showAdminCode}>Показать код</button>
        </div>
        {#if adminCode}
          <div class="code-box">
            <div class="code">{adminCode}</div>
            <button class="ghost-btn" onclick={async () => { copiedAdmin = await copyText(adminCode); if (!copiedAdmin) onError("Не вышло скопировать: выдели код мышкой и нажми Ctrl+C"); }}>
              {copiedAdmin ? "Скопировано" : "Скопировать"}
            </button>
          </div>
        {/if}
      </section>
    </div>
  </div>

  {#if menuFor}
    {@const m = menuFor}
    <div class="modal-bg" role="presentation" onclick={(e) => e.target === e.currentTarget && (menuFor = null)}>
      <div class="confirm glass">
        <h3>{m.nick}</h3>
        <div class="menu">
          {#if prankOf(m.id)}
            <button class="ghost-btn" onclick={() => act(async () => { await invoke("clear_prank", { target: m.id }); menuFor = null; })}>Убрать прикол</button>
          {:else}
            <button class="ghost-btn" onclick={() => { prankFor = { id: m.id, nick: m.nick, thenAccept: false }; menuFor = null; }}>Прикол...</button>
          {/if}
          <button class="danger-btn" onclick={() => { confirmRevoke = m; menuFor = null; }}>Забрать доступ</button>
          <button class="ghost-btn" onclick={() => (menuFor = null)}>Отмена</button>
        </div>
      </div>
    </div>
  {/if}

  {#if prankFor}
    <PrankDialog target={prankFor.id} nick={prankFor.nick} onDone={prankDone} onClose={() => (prankFor = null)} {onError} />
  {/if}

  {#if confirmRevoke}
    <div class="modal-bg" role="presentation">
      <div class="confirm glass">
        <h3>Забрать доступ у {confirmRevoke.nick}?</h3>
        <p>Его выкинет из Тумана у всех. Вернуть можно только новым кодом приглашения.</p>
        <div class="row end">
          <button class="ghost-btn" onclick={() => (confirmRevoke = null)}>Отмена</button>
          <button class="danger-btn" onclick={doRevoke}>Забрать доступ</button>
        </div>
      </div>
    </div>
  {/if}
</div>

<style>
  .modal-bg {
    position: absolute;
    inset: 0;
    background: rgba(0, 0, 0, 0.35);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 10;
  }
  .panel {
    width: 620px;
    max-height: calc(100% - 80px);
    display: flex;
    flex-direction: column;
    padding: 28px 28px 10px;
    box-sizing: border-box;
  }
  .head {
    display: flex;
    justify-content: space-between;
    align-items: flex-start;
  }
  .eyebrow,
  .label {
    font-size: 11px;
    font-weight: 700;
    letter-spacing: 0.14em;
    text-transform: uppercase;
    color: var(--muted);
  }
  h2 {
    margin: 6px 0 4px;
    font-size: 26px;
    font-weight: 800;
  }
  .sub,
  .hint,
  .empty,
  .meta,
  p {
    font-size: 13px;
    line-height: 1.5;
    color: var(--muted);
  }
  .x {
    width: 34px;
    height: 34px;
    border: 0;
    border-radius: 10px;
    background: var(--panel);
    color: var(--text);
  }
  .scroll {
    overflow: auto;
    margin-top: 12px;
  }
  section {
    padding: 16px 0;
    border-top: 1px solid var(--line);
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
  }
  .row.end {
    justify-content: flex-end;
  }
  .req {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 12px;
    border-radius: 14px;
    background: var(--panel);
  }
  .ava {
    width: 40px;
    height: 40px;
    border-radius: 50%;
    background: #6f7a7c;
    color: #fff;
    font-weight: 700;
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
  .name {
    font-weight: 700;
  }
  .acc-btn,
  .ghost-btn,
  .danger-btn {
    height: 36px;
    padding: 0 14px;
    border-radius: 10px;
    border: 0;
    font-weight: 700;
    font-size: 13px;
    white-space: nowrap;
  }
  .acc-btn {
    background: var(--accent);
    color: var(--on-accent);
  }
  .acc-btn:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .ghost-btn {
    background: var(--panel);
    color: var(--text);
  }
  .danger-btn {
    background: var(--danger);
    color: #fff;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
  .chip {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 12px;
    border-radius: 999px;
    border: 1px solid var(--line);
    background: var(--panel);
    color: var(--text);
    font-size: 13px;
    font-weight: 600;
  }
  .chip:not(:disabled):hover {
    border-color: var(--danger);
  }
  .chip:disabled {
    cursor: default;
  }
  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--muted);
  }
  .dot.on {
    background: var(--ok);
  }
  .code-box {
    display: flex;
    gap: 8px;
    align-items: center;
  }
  .code {
    flex: 1;
    min-width: 0;
    padding: 10px 12px;
    border-radius: 12px;
    background: var(--panel);
    font-family: ui-monospace, monospace;
    font-size: 12px;
    word-break: break-all;
    user-select: all;
    max-height: 90px;
    overflow: auto;
  }
  .field {
    flex: 1;
    padding: 9px 12px;
    border-radius: 10px;
    border: 1px solid var(--line);
    background: var(--panel);
    color: var(--text);
    font-size: 14px;
    outline: none;
  }
  .menu {
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin-top: 10px;
  }
  .menu button {
    height: 40px;
  }
  .confirm {
    width: 380px;
    padding: 24px;
  }
  h3 {
    margin: 0 0 6px;
    font-size: 18px;
  }
</style>
