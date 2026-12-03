<script lang="ts">
  import TitleBar from "$lib/TitleBar.svelte";

  // Шаг 2: тестовые данные. Настоящие участники и чат появятся в шагах 3 и 4.
  type Member = { name: string; status: string; color: string; speaking?: boolean; muted?: boolean; away?: boolean };
  type Msg = { name: string; time: string; text: string; color: string; media?: string };

  const groups = [
    { name: "Вечерняя катка", short: "ВК", active: true, unread: 0 },
    { name: "CS2 пати", short: "CS", active: false, unread: 3 },
    { name: "Школа", short: "Ш", active: false, unread: 12 },
    { name: "Мемы", short: "М", active: false, unread: 0 },
  ];

  const members: Member[] = [
    { name: "Валера", status: "Говорит", color: "#B9774A", speaking: true },
    { name: "Жека", status: "В игре · CS2", color: "#5E7F73" },
    { name: "Дамир", status: "В игре · CS2", color: "#6B6FA0", speaking: true },
    { name: "Арсен", status: "Микрофон выключен", color: "#8A5E7A", muted: true },
    { name: "Тимур", status: "В игре · CS2", color: "#4F7792" },
    { name: "Алихан", status: "Не в сети", color: "#6F7A7C", away: true },
  ];

  let messages: Msg[] = $state([
    { name: "Дамир", time: "21:04", text: "го ещё одну, я разогрелся", color: "#6B6FA0" },
    { name: "Жека", time: "21:05", text: "смотрите какой я смок кинул на мираже", color: "#5E7F73", media: "[скрин из игры]" },
    { name: "Тимур", time: "21:06", text: "звук вообще не лагает, кайф", color: "#4F7792", media: "[GIF]" },
    { name: "Валера", time: "21:07", text: "ну я ж говорил, закидываю лобби", color: "#B9774A" },
  ]);

  let draft = $state("");

  function send(e: SubmitEvent) {
    e.preventDefault();
    const text = draft.trim();
    if (!text) return;
    const now = new Date();
    const time = now.toTimeString().slice(0, 5);
    messages.push({ name: "Валера", time, text, color: "#B9774A" });
    draft = "";
  }
</script>

<div class="app">
  <div class="bg" aria-hidden="true"></div>
  <div class="tint" aria-hidden="true"></div>

  <div class="shell">
    <TitleBar />

    <div class="cols">
      <nav aria-label="Группы" class="groups glass">
        {#each groups as g}
          <div class="g-wrap">
            <span class="g-bar" style:height={g.active ? "28px" : "0px"}></span>
            <button
              class="g"
              class:active={g.active}
              aria-label={g.name}
              title={g.name}
            >
              {g.short}
              {#if g.unread}<span class="badge">{g.unread}</span>{/if}
            </button>
          </div>
        {/each}
        <button class="g-add" aria-label="Создать группу">
          <svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M12 5v14M5 12h14"></path></svg>
        </button>
        <div style="flex: 1"></div>
        <button class="g-req" aria-label="Заявки на вход: 2">
          <svg aria-hidden="true" width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z"></path><path d="m9 12 2 2 4-4"></path></svg>
          <span class="badge acc">2</span>
        </button>
      </nav>

      <aside class="room glass">
        <div class="room-head">
          <div class="eyebrow">Группа · голос</div>
          <h1>Вечерняя катка</h1>
          <div class="room-stat"><span class="dot"></span>5 в голосе · 14 мс</div>
        </div>

        <div class="members">
          {#each members as m}
            <div class="member" class:speaking={m.speaking}>
              <div class="ava" style:background={m.color} style:opacity={m.away ? 0.45 : 1}>{m.name[0]}</div>
              <div class="m-text">
                <div class="m-name" style:opacity={m.away ? 0.45 : 1}>{m.name}</div>
                <div class="m-status">{m.status}</div>
              </div>
              {#if m.muted}
                <svg role="img" aria-label="Микрофон выключен" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="var(--muted)" stroke-width="2" stroke-linecap="round"><path d="M9 9v3a3 3 0 0 0 5 2.2M15 9.3V5a3 3 0 0 0-5.7-1.3"></path><path d="M19 11a7 7 0 0 1-1 3.5M5 11a7 7 0 0 0 11 5.7M12 19v3M3 3l18 18"></path></svg>
              {/if}
              {#if m.speaking}
                <div role="img" aria-label="Говорит" class="eq"><span style="height:6px"></span><span style="height:14px"></span><span style="height:9px"></span></div>
              {/if}
            </div>
          {/each}
          <button class="invite">
            <svg aria-hidden="true" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M12 5v14M5 12h14"></path></svg>
            Пригласить друга по коду
          </button>
        </div>

        <div class="me">
          <div class="me-ava">В</div>
          <div class="m-text">
            <div class="me-name">Валера</div>
            <div class="me-sub">Push-to-talk · V</div>
          </div>
          <button class="icon-btn" aria-label="Микрофон">
            <svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><rect x="9" y="2" width="6" height="12" rx="3"></rect><path d="M5 11a7 7 0 0 0 14 0M12 18v4"></path></svg>
          </button>
          <button class="icon-btn" aria-label="Звук">
            <svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M3 14v-2a9 9 0 0 1 18 0v2"></path><rect x="3" y="14" width="5" height="7" rx="2"></rect><rect x="16" y="14" width="5" height="7" rx="2"></rect></svg>
          </button>
          <button class="icon-btn hang" aria-label="Выйти из комнаты">
            <svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M22 16.9v3a2 2 0 0 1-2.2 2A19.8 19.8 0 0 1 2.1 4.2 2 2 0 0 1 4.1 2h3a2 2 0 0 1 2 1.7c.1 1 .4 1.9.7 2.8a2 2 0 0 1-.5 2.1L8 9.8a16 16 0 0 0 6 6l1.3-1.3a2 2 0 0 1 2.1-.4c.9.3 1.8.6 2.8.7a2 2 0 0 1 1.7 2z" transform="rotate(135 12 12)"></path></svg>
          </button>
        </div>
      </aside>

      <main class="chat glass">
        <div class="chat-head">
          <div class="ch-title">
            <svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="var(--muted)" stroke-width="2" stroke-linecap="round"><path d="M4 9h16M4 15h16M10 3 8 21M16 3l-2 18"></path></svg>
            <span class="ch-name">общий</span>
            <span class="ch-sub">· 6 друзей</span>
          </div>
          <div class="pill">
            <svg aria-hidden="true" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><rect x="3" y="11" width="18" height="11" rx="2"></rect><path d="M7 11V7a5 5 0 0 1 10 0v4"></path></svg>
            Только по приглашению
          </div>
        </div>

        <div class="msgs">
          <div class="day">Сегодня</div>
          {#each messages as msg}
            <div class="msg">
              <div class="msg-ava" style:background={msg.color}>{msg.name[0]}</div>
              <div class="m-text">
                <div class="msg-meta"><span class="msg-name">{msg.name}</span><span class="msg-time">{msg.time}</span></div>
                <div class="msg-text">{msg.text}</div>
                {#if msg.media}<div class="media">{msg.media}</div>{/if}
              </div>
            </div>
          {/each}
        </div>

        <form class="composer-wrap" onsubmit={send}>
          <div class="composer">
            <label for="msg" class="sr-only">Сообщение</label>
            <input id="msg" bind:value={draft} placeholder="Написать в #общий" autocomplete="off" />
            <button type="button" class="c-btn gif" aria-label="Гифки">GIF</button>
            <button type="button" class="c-btn" aria-label="Прикрепить картинку">
              <svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><rect x="3" y="3" width="18" height="18" rx="3"></rect><circle cx="9" cy="9" r="2"></circle><path d="m21 15-5-5L5 21"></path></svg>
            </button>
            <button type="submit" class="send" aria-label="Отправить">
              <svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M22 2 11 13M22 2l-7 20-4-9-9-4z"></path></svg>
            </button>
          </div>
        </form>
      </main>
    </div>
  </div>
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
    font-size: 11px;
    color: var(--muted);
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
  .media {
    margin-top: 8px;
    width: 240px;
    height: 124px;
    border-radius: 14px;
    border: 1px solid var(--line);
    background: var(--panel);
    display: flex;
    align-items: center;
    justify-content: center;
    font-size: 12px;
    color: var(--muted);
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
</style>
