// What the page says in a browser that cannot run Hearth, in the languages of
// the app (which is not there to say it).

interface Texts {
  title: string;
  why: string;
  secure: string;
  open: string;
  install: string;
}

const texts: Record<string, Texts> = {
  en: {
    title: 'Hearth does not run in this browser yet',
    why: 'Open this page in Chrome, Edge, Brave or another recent Chromium browser, or install the app.',
    secure: 'Browsers only run Hearth on a page whose address begins with https://.',
    open: 'Open in Hearth',
    install: 'Install the app',
  },
  de: {
    title: 'Hearth läuft in diesem Browser noch nicht',
    why: 'Öffne diese Seite in Chrome, Edge, Brave oder einem anderen aktuellen Chromium-Browser, oder installiere die App.',
    secure: 'Browser führen Hearth nur auf einer Seite aus, deren Adresse mit https:// beginnt.',
    open: 'In Hearth öffnen',
    install: 'App installieren',
  },
  es: {
    title: 'Hearth aún no funciona en este navegador',
    why: 'Abre esta página en Chrome, Edge, Brave u otro navegador Chromium reciente, o instala la aplicación.',
    secure: 'Los navegadores solo ejecutan Hearth en una página cuya dirección empieza por https://.',
    open: 'Abrir en Hearth',
    install: 'Instalar la aplicación',
  },
  fr: {
    title: 'Hearth ne fonctionne pas encore dans ce navigateur',
    why: 'Ouvrez cette page dans Chrome, Edge, Brave ou un autre navigateur Chromium récent, ou installez l’application.',
    secure: 'Les navigateurs n’exécutent Hearth que sur une page dont l’adresse commence par https://.',
    open: 'Ouvrir dans Hearth',
    install: 'Installer l’application',
  },
  pl: {
    title: 'Hearth nie działa jeszcze w tej przeglądarce',
    why: 'Otwórz tę stronę w Chrome, Edge, Brave lub innej aktualnej przeglądarce Chromium albo zainstaluj aplikację.',
    secure: 'Przeglądarki uruchamiają Hearth tylko na stronie, której adres zaczyna się od https://.',
    open: 'Otwórz w Hearth',
    install: 'Zainstaluj aplikację',
  },
  'pt-BR': {
    title: 'O Hearth ainda não funciona neste navegador',
    why: 'Abra esta página no Chrome, Edge, Brave ou outro navegador Chromium recente, ou instale o aplicativo.',
    secure: 'Os navegadores só executam o Hearth em uma página cujo endereço começa com https://.',
    open: 'Abrir no Hearth',
    install: 'Instalar o aplicativo',
  },
  ru: {
    title: 'Hearth пока не работает в этом браузере',
    why: 'Откройте эту страницу в Chrome, Edge, Brave или другом свежем браузере на Chromium либо установите приложение.',
    secure: 'Браузеры запускают Hearth только на странице, адрес которой начинается с https://.',
    open: 'Открыть в Hearth',
    install: 'Установить приложение',
  },
  ja: {
    title: 'Hearthはまだこのブラウザーに対応していません',
    why: 'Chrome、Edge、BraveなどのChromium系の最新ブラウザーでこのページを開くか、アプリをインストールしてください。',
    secure: 'ブラウザーでHearthを使うには、アドレスがhttps://で始まるページが必要です。',
    open: 'Hearthで開く',
    install: 'アプリをインストール',
  },
  ko: {
    title: 'Hearth는 아직 이 브라우저에서 실행되지 않습니다',
    why: 'Chrome, Edge, Brave 또는 다른 최신 Chromium 브라우저에서 이 페이지를 열거나 앱을 설치하세요.',
    secure: '브라우저는 주소가 https://로 시작하는 페이지에서만 Hearth를 실행합니다.',
    open: 'Hearth에서 열기',
    install: '앱 설치',
  },
  'zh-CN': {
    title: 'Hearth 暂不支持此浏览器',
    why: '请在 Chrome、Edge、Brave 或其他较新的 Chromium 浏览器中打开此页，或安装应用。',
    secure: '浏览器只在地址以 https:// 开头的页面上运行 Hearth。',
    open: '在 Hearth 中打开',
    install: '安装应用',
  },
};

/** Whether this browser lacks what the app needs. Firefox and Safari have
 * WebTransport too, but the app was only made for Chromium, which alone says
 * what it is in `userAgentData`. */
export function missing(): boolean {
  return !('WebTransport' in window && 'userAgentData' in navigator);
}

function speaks(): string {
  const tags = Object.keys(texts);
  const main = (tag: string) => tag.toLowerCase().split('-')[0];
  for (const l of navigator.languages) {
    const known = tags.find((t) => main(t) === main(l));
    if (known) return known;
  }
  return 'en';
}

/** Say in `at` what to do instead, with the invitation that led here, if any. */
export function tell(at: HTMLElement): void {
  const lang = speaks();
  const t = texts[lang]!;
  const make = <K extends keyof HTMLElementTagNameMap>(tag: K, text: string) => {
    const e = document.createElement(tag);
    e.textContent = text;
    return e;
  };
  const link = (text: string, to: string) => {
    const a = make('a', text);
    a.href = to;
    return a;
  };
  document.documentElement.lang = lang;
  const site = document.querySelector<HTMLMetaElement>('meta[name="hearth-site"]')?.content;
  const what = document.createElement('div');
  what.append(make('h1', t.title), make('p', isSecureContext ? t.why : t.secure));
  if (/^#(add|join)\//.test(location.hash)) what.append(link(t.open, `hearth://${location.hash.slice(1)}`));
  if (site) what.append(link(t.install, new URL('start/install/', site).href));
  at.className = 'told';
  at.replaceChildren(what);
}
