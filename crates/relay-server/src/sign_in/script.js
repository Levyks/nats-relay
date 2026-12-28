// The sign-in page. It is plain HTML so that password managers know it, and so that
// it is there before the console, which it loads in the background.
"use strict";

const TEXTS = {
  en: {},
  "pt-BR": {
    promise: "Veja o que o seu NATS está fazendo.",
    promise_text: "Streams, consumers, conexões e mensagens ao vivo de todos os seus clusters, em um só lugar.",
    title: "Entrar",
    subtitle: "Use a conta que o administrador indicou para você.",
    name: "Nome",
    password: "Senha",
    show: "Mostrar",
    hide: "Ocultar",
    remember: "Manter conectado",
    remember_hint: "Por 90 dias neste computador. Deixe desmarcado em um compartilhado.",
    enter: "Entrar",
    language: "Idioma",
    theme: "Claro ou escuro",
    missing_name: "Informe seu nome",
    missing_password: "Informe sua senha",
    wrong: "Nome ou senha incorretos.",
    too_many: "Tentativas demais. Tente de novo em {minutes} min.",
    directory: "O diretório LDAP que confere sua senha não responde. Tente de novo mais tarde.",
    unreachable: "Não foi possível falar com o servidor do Relay.",
    failed: "O servidor do Relay respondeu com {status}.",
    not_kept: "O navegador não guardou a sessão. Abra o Relay por HTTPS e permita cookies.",
  },
};
// The page itself is in English; these are the words that are not on it.
const ENGLISH = {
  hide: "Hide",
  missing_name: "Enter your name",
  missing_password: "Enter your password",
  wrong: "Wrong name or password.",
  too_many: "Too many attempts. Try again in {minutes} min.",
  directory: "The LDAP directory that checks your password does not answer. Try again later.",
  unreachable: "The server of Relay cannot be reached.",
  failed: "The server of Relay answered with {status}.",
  not_kept: "The browser did not keep the session. Open Relay over HTTPS and allow cookies.",
};

// What was chosen on this page. A browser may refuse to keep it.
function kept(key) {
  try { return localStorage.getItem("relay.sign-in." + key); } catch { return null; }
}
function keep(key, value) {
  try { localStorage.setItem("relay.sign-in." + key, value); } catch { /* not kept */ }
}

// What was chosen during this visit goes to the console with the sign-in. What an
// earlier visitor left here does not: it would undo what this one has saved.
const chosen = {};

const root = document.documentElement;
const night = matchMedia("(prefers-color-scheme: dark)");
function paint() {
  root.dataset.theme = kept("theme") ?? (night.matches ? "dark" : "light");
}
paint();
night.addEventListener("change", paint);

let language = kept("language");
if (!(language in TEXTS)) {
  const wanted = navigator.languages.find((l) => /^(en|pt)\b/i.test(l)) ?? "en";
  language = /^pt/i.test(wanted) ? "pt-BR" : "en";
}

function word(key, values = {}) {
  const text = TEXTS[language][key] ?? ENGLISH[key] ?? key;
  return text.replace(/\{(\w+)\}/g, (_, name) => values[name]);
}

document.addEventListener("DOMContentLoaded", () => {
  const at = (id) => document.getElementById(id);
  const [form, name, password, show, enter] =
    ["form", "name", "password", "show", "enter"].map(at);

  // Messages on the page, so that they change with the language.
  const messages = new Map();
  function say(id, key, values) {
    const place = at(id === "failed" ? "why" : id);
    messages.set(id, () => { place.textContent = key ? word(key, values) : ""; });
    messages.get(id)();
    at(id).hidden = !key;
  }

  function translate() {
    root.lang = language;
    for (const element of document.querySelectorAll("[data-t]")) {
      ENGLISH[element.dataset.t] ??= element.textContent;
      element.textContent = word(element.dataset.t);
    }
    for (const element of document.querySelectorAll("[data-label]")) {
      ENGLISH[element.dataset.label] ??= element.getAttribute("aria-label");
      element.setAttribute("aria-label", word(element.dataset.label));
    }
    for (const button of document.querySelectorAll("[data-language]")) {
      button.setAttribute("aria-pressed", button.dataset.language === language);
    }
    for (const message of messages.values()) message();
  }
  translate();

  for (const button of document.querySelectorAll("[data-language]")) {
    button.addEventListener("click", () => {
      language = button.dataset.language;
      keep("language", language);
      chosen.language = language;
      translate();
    });
  }
  at("theme").addEventListener("click", () => {
    chosen.theme = root.dataset.theme === "dark" ? "light" : "dark";
    keep("theme", chosen.theme);
    paint();
  });
  function reveal(open) {
    password.type = open ? "text" : "password";
    show.dataset.t = open ? "hide" : "show";
    show.textContent = word(show.dataset.t);
  }
  show.addEventListener("click", () => {
    reveal(password.type === "password");
    password.focus();
  });

  function check(field, filled) {
    field.setAttribute("aria-invalid", !filled);
    say(field.id + "-error", filled ? null : "missing_" + field.id);
    return filled;
  }
  for (const field of [name, password]) {
    field.addEventListener("input", () => {
      if (field.value) check(field, true);
    });
  }

  const post = (path, body) => fetch(path, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });

  async function signIn() {
    let answer;
    try {
      answer = await post("/api/sign-in", {
        name: name.value,
        password: password.value,
        remember: at("remember").checked,
      });
      if (answer.ok) {
        // A browser drops the cookie without a word, for one over plain HTTP.
        if ((await post("/api/WhoAmI", {})).status === 401) return ["not_kept"];
        if (Object.keys(chosen).length > 0) {
          // Without it the console still opens, only looking as before.
          await post("/api/PreferencesSet", { preferences: chosen }).catch(() => {});
        }
        return null;
      }
    } catch {
      return ["unreachable"];
    }
    if (answer.status === 429) {
      const seconds = Number(answer.headers.get("Retry-After")) || 60;
      return ["too_many", { minutes: Math.ceil(seconds / 60) }];
    }
    // Other refusals have the same status, so the words decide.
    const error = await answer.json().catch(() => null);
    if (error?.text === ENGLISH.wrong) return ["wrong"];
    if (error?.text === ENGLISH.directory) return ["directory"];
    return ["failed", { status: answer.status }];
  }

  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (enter.getAttribute("aria-busy") === "true") return;
    const named = check(name, name.value.trim() !== "");
    const filled = check(password, password.value !== "");
    if (!named || !filled) {
      (named ? password : name).focus();
      return;
    }
    // Hidden again, or a browser offers to keep it as a name.
    reveal(false);
    say("failed", null);
    enter.setAttribute("aria-busy", "true");
    const problem = await signIn();
    if (!problem) {
      // The same address now shows the console.
      location.reload();
      return;
    }
    enter.removeAttribute("aria-busy");
    say("failed", ...problem);
    password.select();
  });

  // The pulse of the logo over the whole side.
  const wave = at("wave");
  function draw() {
    const step = 26;
    const { width, height } = wave.getBoundingClientRect();
    const count = Math.ceil(width / step);
    wave.replaceChildren(...Array.from({ length: count }, (_, x) => {
      // Three waves that never line up, so that it does not look like a pattern.
      const y = Math.sin(x * 0.55) * 0.5 + Math.sin(x * 0.23 + 1) * 0.35 + Math.sin(x * 1.31) * 0.15;
      const half = height * 0.3 * (0.16 + 0.84 * Math.abs(y));
      const bar = document.createElement("i");
      bar.style.left = `${x * step + 8}px`;
      bar.style.top = `${height * 0.4 - half}px`;
      bar.style.height = `${half * 2}px`;
      bar.style.opacity = (10 + 34 * x / count) / 255;
      bar.style.animationDelay = `${-x * 0.7}s`;
      return bar;
    }));
  }
  draw();
  addEventListener("resize", draw);

  // The console, so that it is there when the password is right.
  addEventListener("load", () => {
    for (const file of (document.body.dataset.console ?? "").split(" ").filter(Boolean)) {
      fetch(file).catch(() => {});
    }
  });
});
