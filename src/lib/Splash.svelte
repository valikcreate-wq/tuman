<script lang="ts">
  // Заставка при запуске: живой туман между хребтами (WebGL), ~3 сек.
  // После окончания холст удаляется и WebGL-контекст освобождается: видеокарта свободна.
  import { onMount } from "svelte";

  let { onDone }: { onDone: () => void } = $props();

  let canvas: HTMLCanvasElement | undefined = $state();
  let phase: "run" | "out" | "" = $state("");

  const VERT = `attribute vec2 p; void main(){ gl_Position = vec4(p,0.,1.); }`;
  const FRAG = `
precision highp float;
uniform vec2 res;
uniform float t;      // время, сек
uniform float reveal; // 0..1: туман расходится и открывает приложение
uniform vec3 accent;

float hash(vec2 p){ p = fract(p*vec2(123.34, 456.21)); p += dot(p, p+45.32); return fract(p.x*p.y); }
float noise(vec2 p){
  vec2 i = floor(p), f = fract(p);
  vec2 u = f*f*(3.-2.*f);
  return mix(mix(hash(i), hash(i+vec2(1,0)), u.x), mix(hash(i+vec2(0,1)), hash(i+vec2(1,1)), u.x), u.y);
}
float fbm(vec2 p){
  float v = 0., a = .5;
  mat2 m = mat2(1.6, 1.2, -1.2, 1.6);
  for (int i = 0; i < 5; i++) { v += a*noise(p); p = m*p; a *= .5; }
  return v;
}
// Хребет: высота линии гор на x
float ridge(float x, float seed, float h, float rough){
  return h + (fbm(vec2(x*rough + seed, seed)) - .5) * .32 + abs(sin(x*1.7+seed))*.05;
}

void main(){
  vec2 uv = gl_FragCoord.xy / res;
  float asp = res.x / res.y;
  vec2 q = vec2(uv.x*asp, uv.y);

  // Небо: холодный градиент с тёплым отсветом там, где появится логотип
  vec3 col = mix(vec3(.05,.07,.09), vec3(.16,.2,.23), uv.y);
  col += accent * .10 * exp(-6.*length((uv-vec2(.5,.56))*vec2(asp*.7,1.)));

  // Три слоя гор, дальние светлее (воздушная перспектива), каждый плывёт со своей скоростью
  float drift = t*.015;
  for (int i = 0; i < 3; i++){
    float fi = float(i);
    float depth = 1. - fi/3.;                       // 1 = дальний
    float y = ridge(q.x*.9 + drift*(1.+fi), 3.1+fi*7.3, .48 - fi*.13, 1.4 + fi*.6);
    float m = smoothstep(y+.004, y-.004, uv.y);
    vec3 mc = mix(vec3(.06,.08,.1), vec3(.25,.3,.33), depth*.8);
    col = mix(col, mc, m);
    // Туман в долине между хребтами
    float valley = fbm(vec2(q.x*2. - t*.05*(1.+fi), uv.y*5. + fi*4.));
    float band = smoothstep(.18, 0., abs(uv.y - (y - .05)));
    col = mix(col, vec3(.6,.66,.69), band * valley * .45 * depth);
  }

  // Основной туман: два слоя шума, плывут в разные стороны и «дышат»
  vec2 w = vec2(fbm(q*1.5 + t*.06), fbm(q*1.5 - t*.05 + 7.));
  float f1 = fbm(q*2.2 + w*1.4 + vec2(t*.09, 0.));
  float f2 = fbm(q*4.0 - w + vec2(-t*.13, t*.02));
  float fog = smoothstep(.25, .95, f1*.75 + f2*.45);
  fog *= .55 + .45*smoothstep(1., .1, uv.y);        // гуще внизу
  vec3 fogCol = mix(vec3(.55,.61,.64), vec3(.85,.88,.88), f2);
  col = mix(col, fogCol, fog*.85);

  // Лучи света сквозь туман
  float rays = pow(max(0., fbm(vec2((uv.x-.5)*6. + t*.04, 1.))-.35), 2.) * smoothstep(0., 1., uv.y);
  col += vec3(1.,.93,.82) * rays * .35;

  // Финал: туман сгущается в белую пелену и расходится от центра
  float r = length((uv - .5) * vec2(asp, 1.));
  float edge = fbm(q*3. + t*.2) * .35;
  float hole = smoothstep(reveal*1.6 - .15, reveal*1.6 + .1, r + edge);
  float veil = smoothstep(0., .5, reveal) * (1. - smoothstep(.5, 1., reveal));
  col = mix(col, vec3(.88,.9,.9), veil*.55*hole);

  // Виньетка
  col *= 1. - .35*pow(r, 2.2);
  gl_FragColor = vec4(col, hole);
}`;

  onMount(() => {
    if (matchMedia("(prefers-reduced-motion: reduce)").matches) {
      onDone();
      return;
    }
    const gl = canvas!.getContext("webgl", { premultipliedAlpha: false, antialias: false, powerPreference: "low-power" });
    if (!gl) {
      // Нет WebGL: просто логотип на тёмном фоне.
      phase = "run";
      const t = setTimeout(() => { phase = "out"; setTimeout(onDone, 700); }, 1800);
      return () => clearTimeout(t);
    }
    // Туман мягкий: рисуем в половинном разрешении, глазу незаметно, нагрузка в 4+ раза меньше.
    const scale = 0.5;
    const resize = () => {
      canvas!.width = Math.max(1, innerWidth * scale);
      canvas!.height = Math.max(1, innerHeight * scale);
      gl.viewport(0, 0, canvas!.width, canvas!.height);
    };
    resize();
    addEventListener("resize", resize);

    const sh = (type: number, src: string) => {
      const s = gl.createShader(type)!;
      gl.shaderSource(s, src);
      gl.compileShader(s);
      return s;
    };
    const prog = gl.createProgram()!;
    gl.attachShader(prog, sh(gl.VERTEX_SHADER, VERT));
    gl.attachShader(prog, sh(gl.FRAGMENT_SHADER, FRAG));
    gl.linkProgram(prog);
    if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) {
      removeEventListener("resize", resize);
      onDone();
      return;
    }
    gl.useProgram(prog);
    gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
    const loc = gl.getAttribLocation(prog, "p");
    gl.enableVertexAttribArray(loc);
    gl.vertexAttribPointer(loc, 2, gl.FLOAT, false, 0, 0);
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
    const u = (n: string) => gl.getUniformLocation(prog, n);

    // Цвет свечения и логотипа = акцент из оформления.
    const acc = getComputedStyle(document.documentElement).getPropertyValue("--accent").trim() || "#E9A35B";
    const tmp = document.createElement("canvas").getContext("2d")!;
    tmp.fillStyle = acc;
    const hex = tmp.fillStyle as string;
    const n = parseInt(hex.slice(1), 16);
    gl.uniform3f(u("accent"), ((n >> 16) & 255) / 255, ((n >> 8) & 255) / 255, (n & 255) / 255);

    const HOLD = 2.0, OUT = 1.1;
    const start = performance.now();
    let raf = 0;
    let finished = false;
    requestAnimationFrame(() => (phase = "run"));

    const cleanup = () => {
      if (finished) return;
      finished = true;
      cancelAnimationFrame(raf);
      removeEventListener("resize", resize);
      gl.getExtension("WEBGL_lose_context")?.loseContext();
      onDone();
    };

    const frame = (now: number) => {
      const s = (now - start) / 1000;
      const rv = Math.min(1, Math.max(0, (s - HOLD) / OUT));
      if (s > HOLD && phase !== "out") phase = "out";
      gl.uniform2f(u("res"), canvas!.width, canvas!.height);
      gl.uniform1f(u("t"), s + 3.0);
      gl.uniform1f(u("reveal"), rv * rv * (3 - 2 * rv));
      gl.clearColor(0, 0, 0, 0);
      gl.clear(gl.COLOR_BUFFER_BIT);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
      if (rv < 1) raf = requestAnimationFrame(frame);
      else cleanup();
    };
    raf = requestAnimationFrame(frame);
    skip = cleanup;
    return cleanup;
  });

  let skip = () => onDone();
</script>

<div class="splash {phase}" role="button" tabindex="-1" aria-label="Туман загружается. Нажми, чтобы пропустить" onclick={() => skip()} onkeydown={() => skip()}>
  <canvas bind:this={canvas}></canvas>
  <div class="logo">
    <svg class="mark" viewBox="0 0 24 24" fill="none" stroke="var(--accent)" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 18 9 8l4 6 3-4 5 8z" /><path d="M2 21h20" /></svg>
    <div class="word">Туман</div>
    <div class="tag">для своих</div>
  </div>
</div>

<style>
  .splash {
    position: fixed;
    inset: 0;
    z-index: 100;
    background: transparent;
    cursor: pointer;
    outline: none;
  }
  canvas {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    display: block;
    /* Пока шейдер не нарисовал первый кадр, не видно приложения под ним */
    background: #0b1014;
    transition: background 0.2s;
  }
  .run canvas,
  .out canvas {
    background: transparent;
  }
  .logo {
    position: absolute;
    left: 50%;
    top: 46%;
    transform: translate(-50%, -50%);
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 14px;
    pointer-events: none;
    color: #f1f2ee;
    font-family: "Manrope Variable", system-ui, sans-serif;
  }
  .mark {
    width: 64px;
    height: 64px;
    opacity: 0;
    filter: blur(8px);
  }
  .mark path {
    stroke-dasharray: 80;
    stroke-dashoffset: 80;
  }
  .word {
    font-size: 64px;
    font-weight: 800;
    letter-spacing: 0.5em;
    margin-right: -0.5em;
    opacity: 0;
    filter: blur(14px);
  }
  .tag {
    font-size: 13px;
    font-weight: 600;
    letter-spacing: 0.32em;
    text-transform: uppercase;
    color: #a3adad;
    opacity: 0;
  }
  .run .mark,
  .out .mark {
    animation: in 1.1s 0.35s cubic-bezier(0.2, 0.7, 0.2, 1) forwards;
  }
  .run .mark path,
  .out .mark path {
    animation: draw 1.2s 0.35s cubic-bezier(0.4, 0, 0.2, 1) forwards;
  }
  .run .word,
  .out .word {
    animation: word 1.5s 0.55s cubic-bezier(0.2, 0.7, 0.2, 1) forwards;
  }
  .run .tag,
  .out .tag {
    animation: tag 0.9s 1.25s ease forwards;
  }
  .out .logo {
    animation: logoOut 0.7s cubic-bezier(0.4, 0, 0.2, 1) forwards;
  }
  @keyframes in {
    to {
      opacity: 1;
      filter: blur(0);
    }
  }
  @keyframes draw {
    to {
      stroke-dashoffset: 0;
    }
  }
  @keyframes word {
    to {
      opacity: 1;
      filter: blur(0);
      letter-spacing: 0.06em;
      margin-right: -0.06em;
    }
  }
  @keyframes tag {
    to {
      opacity: 0.9;
    }
  }
  @keyframes logoOut {
    to {
      opacity: 0;
      transform: translate(-50%, -54%) scale(0.96);
      filter: blur(10px);
    }
  }
</style>
