<script lang="ts">
  // Первый запуск у друга (макет Join.dc.html) + вход для второго компа админа.
  import { invoke } from "@tauri-apps/api/core";

  let { join = "", nick: initialNick = "", onError }: { join?: string; nick?: string; onError: (m: string) => void } = $props();

  let mode: "join" | "admin" = $state("join");
  // svelte-ignore state_referenced_locally
  let nick = $state(initialNick); // ник берём один раз, дальше его правит человек
  let code = $state("");
  let password = $state("");
  let busy = $state(false);

  const sent = $derived(join === "sending" || join === "pending");
  const denied = $derived(join.startsWith("denied") ? join.slice(8) : "");

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    busy = true;
    try {
      if (mode === "join") {
        await invoke("join", { nick, code });
      } else {
        await invoke("import_admin", { nick, code, password });
        password = "";
      }
    } catch (err) {
      onError(String(err));
    } finally {
      busy = false;
    }
  }
</script>

<div class="wrap">
  <div class="card glass">
    <h1>Туман</h1>
    {#if sent}
      <div class="sent">
        <div class="check" aria-hidden="true">
          <svg width="28" height="28" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="m5 12 5 5L20 7"></path></svg>
        </div>
        <div class="title">{join === "sending" ? "Отправляю заявку..." : "Заявка отправлена"}</div>
        <p>Ждём, пока админ её примет. Можно свернуть окно, мы напишем, когда пустят.</p>
      </div>
    {:else}
      <form onsubmit={submit}>
        {#if mode === "join"}
          <p>Закрытый чат для своих. Попроси код у админа и отправь заявку.</p>
        {:else}
          <p>Вставь код администратора с другого своего компа и пароль, который ты к нему придумал.</p>
        {/if}
        {#if denied}<div class="err" role="alert">Не вышло: {denied}</div>{/if}

        <label for="nick">Твой ник</label>
        <input id="nick" class="field" bind:value={nick} maxlength="24" placeholder="Например, Алихан" autocomplete="off" />

        <label for="code">{mode === "join" ? "Код приглашения" : "Код администратора"}</label>
        <textarea id="code" class="field code" bind:value={code} rows="3" placeholder={mode === "join" ? "TUMAN-XXXX-XXXX-..." : "TUMAN-ADMIN-..."}></textarea>

        {#if mode === "admin"}
          <label for="pw">Пароль</label>
          <input id="pw" class="field" type="password" bind:value={password} autocomplete="off" />
        {/if}

        <button class="primary" type="submit" disabled={busy || !nick.trim() || !code.trim() || (mode === "admin" && !password)}>
          {busy ? "Подключаюсь..." : mode === "join" ? "Отправить заявку" : "Войти как админ"}
        </button>
      </form>
      <button class="link" onclick={() => (mode = mode === "join" ? "admin" : "join")}>
        {mode === "join" ? "Я администратор" : "У меня код приглашения"}
      </button>
    {/if}
  </div>
</div>

<style>
  .wrap {
    flex: 1;
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .card {
    width: 420px;
    padding: 34px;
    box-sizing: border-box;
  }
  h1 {
    margin: 0 0 8px;
    font-size: 34px;
    font-weight: 800;
    letter-spacing: -0.02em;
  }
  form {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  p {
    margin: 0 0 8px;
    font-size: 14px;
    line-height: 1.5;
    color: var(--muted);
  }
  label {
    margin-top: 8px;
    font-size: 11px;
    font-weight: 700;
    letter-spacing: 0.14em;
    text-transform: uppercase;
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
    resize: none;
    user-select: text;
  }
  .field:focus {
    border-color: var(--accent);
  }
  .code {
    font-family: ui-monospace, monospace;
    font-size: 12px;
  }
  .primary {
    margin-top: 14px;
    height: 46px;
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
  .link {
    margin-top: 14px;
    width: 100%;
    border: 0;
    background: transparent;
    color: var(--muted);
    font-size: 13px;
    font-weight: 700;
  }
  .link:hover {
    color: var(--text);
  }
  .err {
    padding: 10px 12px;
    border-radius: 12px;
    background: color-mix(in srgb, var(--danger) 22%, transparent);
    font-size: 13px;
  }
  .sent {
    text-align: center;
    padding: 10px 0;
  }
  .check {
    width: 56px;
    height: 56px;
    margin: 8px auto 14px;
    border-radius: 50%;
    background: var(--accent);
    color: var(--on-accent);
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .title {
    font-size: 20px;
    font-weight: 800;
    margin-bottom: 6px;
  }
</style>
