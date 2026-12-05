// Оформление (SPEC 3.11). Хранится только на этом компе и никуда не отправляется.
// Настройки лежат в localStorage, своё фото фона: в IndexedDB (там нет лимита в 5 МБ).
// Всё применяется через CSS-переменные на <html>.

import "@fontsource-variable/unbounded";
import "@fontsource-variable/lora";
import "@fontsource-variable/jetbrains-mono";

export type Mode = "auto" | "dark" | "light";
export type Font = "manrope" | "unbounded" | "lora" | "mono";

export type Theme = {
  mode: Mode;
  /** "auto" = по теме, "1".."6" = встроенные, "custom" = своё фото */
  bg: string;
  accent: string | null;
  panel: string | null;
  text: string | null;
  font: Font;
  scale: number;
  radius: number;
  /** Прозрачность панелей в процентах; null = как задумано для темы */
  transp: number | null;
  blur: number;
  /** Заставка с туманом при запуске */
  splash: boolean;
};

export const DEFAULT_THEME: Theme = {
  mode: "auto",
  bg: "auto",
  accent: null,
  panel: null,
  text: null,
  font: "manrope",
  scale: 100,
  radius: 20,
  transp: null,
  blur: 28,
  splash: true,
};

export const BACKGROUNDS = [
  { id: "1", label: "Скалы", file: "bg1-skaly.jpg" },
  { id: "2", label: "Тропа", file: "bg2-tropa.jpg" },
  { id: "3", label: "Снежный лес", file: "bg3-snezhnyj-les.jpg" },
  { id: "4", label: "Ели", file: "bg4-eli.jpg" },
  { id: "5", label: "Дерево", file: "bg5-derevo.jpg" },
  { id: "6", label: "Хвойный туман", file: "bg6-hvojnyj-tuman.jpg" },
];

export const ACCENTS = [
  { color: "#E9A35B", label: "Янтарный" },
  { color: "#8FC4AE", label: "Мятный" },
  { color: "#A9B7E8", label: "Голубой" },
  { color: "#E58F7A", label: "Терракота" },
  { color: "#D6C9A8", label: "Песочный" },
  { color: "#F1F2EE", label: "Белый" },
];

export const FONTS: { id: Font; label: string; css: string }[] = [
  { id: "manrope", label: "Manrope", css: '"Manrope Variable", system-ui, sans-serif' },
  { id: "unbounded", label: "Unbounded", css: '"Unbounded Variable", system-ui, sans-serif' },
  { id: "lora", label: "Lora", css: '"Lora Variable", Georgia, serif' },
  { id: "mono", label: "JetBrains Mono", css: '"JetBrains Mono Variable", ui-monospace, monospace' },
];

export const SCALES = [90, 100, 110, 125];

const KEY = "tuman-theme";
const HEX = /^#[0-9a-fA-F]{6}$/;

const clamp = (v: unknown, lo: number, hi: number, d: number) =>
  typeof v === "number" && isFinite(v) ? Math.min(hi, Math.max(lo, Math.round(v))) : d;
const color = (v: unknown) => (typeof v === "string" && HEX.test(v) ? v.toUpperCase() : null);

/** Проверить и починить тему из файла или хранилища: ничего лишнего не пропускаем. */
export function sanitize(raw: unknown): Theme {
  const r = (raw && typeof raw === "object" ? raw : {}) as Record<string, unknown>;
  return {
    mode: r.mode === "dark" || r.mode === "light" ? r.mode : "auto",
    bg: typeof r.bg === "string" && ["auto", "custom", ...BACKGROUNDS.map((b) => b.id)].includes(r.bg) ? r.bg : "auto",
    accent: color(r.accent),
    panel: color(r.panel),
    text: color(r.text),
    font: FONTS.some((f) => f.id === r.font) ? (r.font as Font) : "manrope",
    scale: SCALES.includes(r.scale as number) ? (r.scale as number) : 100,
    radius: clamp(r.radius, 6, 28, 20),
    transp: r.transp == null ? null : clamp(r.transp, 0, 90, 38),
    blur: clamp(r.blur, 0, 40, 28),
    splash: r.splash !== false,
  };
}

// ---------- своё фото фона (IndexedDB) ----------

function db(): Promise<IDBDatabase> {
  return new Promise((ok, fail) => {
    const req = indexedDB.open("tuman", 1);
    req.onupgradeneeded = () => req.result.createObjectStore("files");
    req.onsuccess = () => ok(req.result);
    req.onerror = () => fail(req.error);
  });
}
async function idb<T>(mode: IDBTransactionMode, fn: (s: IDBObjectStore) => IDBRequest): Promise<T> {
  const d = await db();
  return new Promise((ok, fail) => {
    const req = fn(d.transaction("files", mode).objectStore("files"));
    req.onsuccess = () => ok(req.result as T);
    req.onerror = () => fail(req.error);
  });
}
export const loadCustomBg = () => idb<Blob | undefined>("readonly", (s) => s.get("bg")).catch(() => undefined);
export const saveCustomBg = (b: Blob) => idb("readwrite", (s) => s.put(b, "bg"));

export const MAX_BG_BYTES = 20 * 1024 * 1024;

/** Фото уменьшаем до 2560 px по длинной стороне. Гифки оставляем как есть, чтобы не потерять анимацию. */
export async function prepareBackground(file: File): Promise<Blob> {
  if (!/^image\/(jpeg|png|gif|webp)$/.test(file.type)) throw new Error("Подходят только JPG, PNG, GIF и WEBP");
  if (file.size > MAX_BG_BYTES) throw new Error("Файл больше 20 МБ");
  if (file.type === "image/gif") return file;
  const bmp = await createImageBitmap(file);
  const k = Math.min(1, 2560 / Math.max(bmp.width, bmp.height));
  if (k === 1 && file.size < 4 * 1024 * 1024) return file;
  const c = document.createElement("canvas");
  c.width = Math.round(bmp.width * k);
  c.height = Math.round(bmp.height * k);
  c.getContext("2d")!.drawImage(bmp, 0, 0, c.width, c.height);
  return await new Promise((ok) => c.toBlob((b) => ok(b!), "image/jpeg", 0.88));
}

// ---------- состояние и применение ----------

export const theme = $state<{ t: Theme; customBgUrl: string | null; dark: boolean }>({
  t: DEFAULT_THEME,
  customBgUrl: null,
  dark: true,
});

const systemDark = () => typeof matchMedia !== "undefined" && matchMedia("(prefers-color-scheme: dark)").matches;

function hexToRgb(h: string) {
  const n = parseInt(h.slice(1), 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}
function luminance(h: string) {
  const [r, g, b] = hexToRgb(h).map((v) => {
    const c = v / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

/** Размер интерфейса: родной зум окна (как Ctrl+плюс). CSS-зум ломал высоту окна и перетаскивание. */
let lastZoom = 0;
function applyZoom(scale: number) {
  if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) return;
  // Маленькие окна (призыв, оверлей) не масштабируем.
  if (new URLSearchParams(location.search).has("view")) return;
  if (scale === lastZoom) return;
  lastZoom = scale;
  import("@tauri-apps/api/webview").then(({ getCurrentWebview }) => getCurrentWebview().setZoom(scale / 100)).catch(() => {});
}

export function apply(t: Theme = theme.t) {
  const root = document.documentElement;
  const st = root.style;
  const dark = t.mode === "dark" || (t.mode === "auto" && systemDark());
  theme.dark = dark;
  root.dataset.theme = dark ? "dark" : "light";

  const set = (k: string, v: string | null) => (v == null ? st.removeProperty(k) : st.setProperty(k, v));

  if (t.accent) {
    set("--accent", t.accent);
    set("--on-accent", luminance(t.accent) > 0.35 ? "#15110b" : "#ffffff");
  } else {
    set("--accent", null);
    set("--on-accent", null);
  }

  const panelRgb = t.panel ? hexToRgb(t.panel).join(",") : dark ? "14,19,23" : "250,251,249";
  const transp = t.transp ?? (dark ? 38 : 28);
  set("--glass", `rgba(${panelRgb},${(1 - transp / 100).toFixed(2)})`);

  if (t.text) {
    set("--text", t.text);
    set("--text2", t.text);
    set("--muted", `color-mix(in srgb, ${t.text} 62%, transparent)`);
  } else {
    set("--text", null);
    set("--text2", null);
    set("--muted", null);
  }

  set("--font", FONTS.find((f) => f.id === t.font)!.css);
  set("--radius", `${t.radius}px`);
  set("--blur", `${t.blur}px`);
  applyZoom(t.scale);

  let url: string | null = null;
  if (t.bg === "custom" && theme.customBgUrl) url = theme.customBgUrl;
  else {
    const id = t.bg === "auto" || t.bg === "custom" ? (dark ? "1" : "5") : t.bg;
    url = "/backgrounds/" + BACKGROUNDS.find((b) => b.id === id)!.file;
  }
  set("--bg-image", `url("${url}")`);
}

export function update(patch: Partial<Theme>) {
  theme.t = sanitize({ ...theme.t, ...patch });
  localStorage.setItem(KEY, JSON.stringify(theme.t));
  apply();
}

export function reset() {
  update(DEFAULT_THEME);
}

export async function setCustomBackground(file: File) {
  const blob = await prepareBackground(file);
  await saveCustomBg(blob);
  if (theme.customBgUrl) URL.revokeObjectURL(theme.customBgUrl);
  theme.customBgUrl = URL.createObjectURL(blob);
  update({ bg: "custom" });
}

export async function init() {
  try {
    theme.t = sanitize(JSON.parse(localStorage.getItem(KEY) || "{}"));
  } catch {
    theme.t = DEFAULT_THEME;
  }
  apply();
  matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => apply());
  const blob = await loadCustomBg();
  if (blob) {
    theme.customBgUrl = URL.createObjectURL(blob);
    apply();
  }
}

// ---------- файл .tuman-theme ----------

const blobToDataUrl = (b: Blob) =>
  new Promise<string>((ok) => {
    const r = new FileReader();
    r.onload = () => ok(r.result as string);
    r.readAsDataURL(b);
  });

export async function exportTheme(withBackground: boolean): Promise<string> {
  const out: Record<string, unknown> = { format: "tuman-theme", version: 1, theme: theme.t };
  if (withBackground && theme.t.bg === "custom") {
    const blob = await loadCustomBg();
    if (blob) out.background = await blobToDataUrl(blob);
  }
  return JSON.stringify(out);
}

export async function importTheme(text: string) {
  let data: Record<string, unknown>;
  try {
    data = JSON.parse(text);
  } catch {
    throw new Error("Это не файл темы Тумана");
  }
  if (data.format !== "tuman-theme") throw new Error("Это не файл темы Тумана");
  const t = sanitize(data.theme);
  const bg = data.background;
  if (typeof bg === "string" && /^data:image\/(jpeg|png|gif|webp);base64,/.test(bg)) {
    const blob = await (await fetch(bg)).blob();
    if (blob.size <= MAX_BG_BYTES) {
      await saveCustomBg(blob);
      if (theme.customBgUrl) URL.revokeObjectURL(theme.customBgUrl);
      theme.customBgUrl = URL.createObjectURL(blob);
    }
  } else if (t.bg === "custom" && !theme.customBgUrl) {
    t.bg = "auto";
  }
  update(t);
}
