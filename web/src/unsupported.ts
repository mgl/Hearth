// What the page says before the app is there, in its languages: that this
// browser cannot run it, or that an iPhone should have it on its home screen.

interface Texts {
  title: string;
  why: string;
  secure: string;
  open: string;
  install: string;
  update: string;
  home: string;
  homeHow: string;
  invited: string;
  copy: string;
  copied: string;
  stay: string;
}

const texts: Record<string, Texts> = {
  en: {
    title: 'Hearth does not run in this browser yet',
    why: 'Open this page in Chrome, Edge, Brave or another recent Chromium browser, or install the app.',
    secure: 'Browsers only run Hearth on a page whose address begins with https://.',
    open: 'Open in Hearth',
    install: 'Install the app',
    update: 'Hearth needs iOS or iPadOS 26.4 or later. Update this device in Settings › General › Software Update.',
    home: 'Add Hearth to your home screen',
    homeHow: 'Tap Share, then “Add to Home Screen”, and open Hearth from there. It keeps a profile of its own, apart from this page, and only there can it tell you of messages when it is closed.',
    invited: 'Copy your invitation first: you will paste it there.',
    copy: 'Copy the invitation',
    copied: 'Copied',
    stay: 'Continue here',
  },
  de: {
    title: 'Hearth läuft in diesem Browser noch nicht',
    why: 'Öffne diese Seite in Chrome, Edge, Brave oder einem anderen aktuellen Chromium-Browser, oder installiere die App.',
    secure: 'Browser führen Hearth nur auf einer Seite aus, deren Adresse mit https:// beginnt.',
    open: 'In Hearth öffnen',
    install: 'App installieren',
    update: 'Hearth braucht iOS oder iPadOS 26.4 oder neuer. Aktualisiere dieses Gerät unter „Einstellungen“ › „Allgemein“ › „Softwareupdate“.',
    home: 'Füge Hearth zum Home-Bildschirm hinzu',
    homeHow: 'Tippe auf „Teilen“, dann auf „Zum Home-Bildschirm“, und öffne Hearth von dort. Es hat dort ein eigenes Profil, getrennt von dieser Seite, und nur dort kann es dir Nachrichten melden, wenn es geschlossen ist.',
    invited: 'Kopiere zuerst deine Einladung: Du fügst sie dort ein.',
    copy: 'Einladung kopieren',
    copied: 'Kopiert',
    stay: 'Hier fortfahren',
  },
  es: {
    title: 'Hearth aún no funciona en este navegador',
    why: 'Abre esta página en Chrome, Edge, Brave u otro navegador Chromium reciente, o instala la aplicación.',
    secure: 'Los navegadores solo ejecutan Hearth en una página cuya dirección empieza por https://.',
    open: 'Abrir en Hearth',
    install: 'Instalar la aplicación',
    update: 'Hearth necesita iOS o iPadOS 26.4 o posterior. Actualiza este dispositivo en Ajustes › General › Actualización de software.',
    home: 'Añade Hearth a la pantalla de inicio',
    homeHow: 'Toca Compartir, luego «Añadir a pantalla de inicio», y abre Hearth desde allí. Allí tiene su propio perfil, aparte del de esta página, y solo allí puede avisarte de los mensajes cuando está cerrado.',
    invited: 'Copia antes tu invitación: la pegarás allí.',
    copy: 'Copiar la invitación',
    copied: 'Copiada',
    stay: 'Continuar aquí',
  },
  fr: {
    title: 'Hearth ne fonctionne pas encore dans ce navigateur',
    why: 'Ouvrez cette page dans Chrome, Edge, Brave ou un autre navigateur Chromium récent, ou installez l’application.',
    secure: 'Les navigateurs n’exécutent Hearth que sur une page dont l’adresse commence par https://.',
    open: 'Ouvrir dans Hearth',
    install: 'Installer l’application',
    update: 'Hearth a besoin d’iOS ou d’iPadOS 26.4 ou plus récent. Mettez à jour cet appareil dans Réglages › Général › Mise à jour logicielle.',
    home: 'Ajoutez Hearth à l’écran d’accueil',
    homeHow: 'Touchez Partager, puis « Sur l’écran d’accueil », et ouvrez Hearth de là. Il y a son propre profil, distinct de celui de cette page, et c’est seulement là qu’il peut vous prévenir des messages quand il est fermé.',
    invited: 'Copiez d’abord votre invitation : vous la collerez là-bas.',
    copy: 'Copier l’invitation',
    copied: 'Copiée',
    stay: 'Continuer ici',
  },
  pl: {
    title: 'Hearth nie działa jeszcze w tej przeglądarce',
    why: 'Otwórz tę stronę w Chrome, Edge, Brave lub innej aktualnej przeglądarce Chromium albo zainstaluj aplikację.',
    secure: 'Przeglądarki uruchamiają Hearth tylko na stronie, której adres zaczyna się od https://.',
    open: 'Otwórz w Hearth',
    install: 'Zainstaluj aplikację',
    update: 'Hearth wymaga iOS lub iPadOS 26.4 albo nowszego. Zaktualizuj to urządzenie w Ustawienia › Ogólne › Uaktualnienia.',
    home: 'Dodaj Hearth do ekranu początkowego',
    homeHow: 'Stuknij Udostępnij, potem „Do ekranu początkowego”, i otwórz Hearth stamtąd. Ma tam własny profil, oddzielny od tej strony, i tylko tam może powiadamiać o wiadomościach, gdy jest zamknięty.',
    invited: 'Najpierw skopiuj zaproszenie: wkleisz je tam.',
    copy: 'Kopiuj zaproszenie',
    copied: 'Skopiowano',
    stay: 'Kontynuuj tutaj',
  },
  'pt-BR': {
    title: 'O Hearth ainda não funciona neste navegador',
    why: 'Abra esta página no Chrome, Edge, Brave ou outro navegador Chromium recente, ou instale o aplicativo.',
    secure: 'Os navegadores só executam o Hearth em uma página cujo endereço começa com https://.',
    open: 'Abrir no Hearth',
    install: 'Instalar o aplicativo',
    update: 'O Hearth precisa do iOS ou iPadOS 26.4 ou posterior. Atualize este aparelho em Ajustes › Geral › Atualização de Software.',
    home: 'Adicione o Hearth à Tela de Início',
    homeHow: 'Toque em Compartilhar, depois em “Adicionar à Tela de Início”, e abra o Hearth por lá. Lá ele tem um perfil próprio, separado do desta página, e só lá pode avisar das mensagens quando está fechado.',
    invited: 'Copie antes o seu convite: você vai colá-lo lá.',
    copy: 'Copiar o convite',
    copied: 'Copiado',
    stay: 'Continuar aqui',
  },
  ru: {
    title: 'Hearth пока не работает в этом браузере',
    why: 'Откройте эту страницу в Chrome, Edge, Brave или другом свежем браузере на Chromium либо установите приложение.',
    secure: 'Браузеры запускают Hearth только на странице, адрес которой начинается с https://.',
    open: 'Открыть в Hearth',
    install: 'Установить приложение',
    update: 'Для Hearth нужна iOS или iPadOS 26.4 или новее. Обновите устройство: «Настройки» › «Основные» › «Обновление ПО».',
    home: 'Добавьте Hearth на экран «Домой»',
    homeHow: 'Нажмите «Поделиться», затем «На экран „Домой“», и открывайте Hearth оттуда. Там у него свой профиль, отдельный от этой страницы, и только там он может уведомлять о сообщениях, когда закрыт.',
    invited: 'Сначала скопируйте приглашение: вы вставите его там.',
    copy: 'Скопировать приглашение',
    copied: 'Скопировано',
    stay: 'Продолжить здесь',
  },
  ja: {
    title: 'Hearthはまだこのブラウザーに対応していません',
    why: 'Chrome、Edge、BraveなどのChromium系の最新ブラウザーでこのページを開くか、アプリをインストールしてください。',
    secure: 'ブラウザーでHearthを使うには、アドレスがhttps://で始まるページが必要です。',
    open: 'Hearthで開く',
    install: 'アプリをインストール',
    update: 'HearthにはiOSまたはiPadOS 26.4以降が必要です。「設定」›「一般」›「ソフトウェアアップデート」で更新してください。',
    home: 'Hearthをホーム画面に追加してください',
    homeHow: '共有をタップし、「ホーム画面に追加」を選んで、そこからHearthを開いてください。そこではこのページとは別のプロフィールを使い、閉じているときにメッセージを通知できるのもそこだけです。',
    invited: '先に招待をコピーしてください。あとでそこに貼り付けます。',
    copy: '招待をコピー',
    copied: 'コピーしました',
    stay: 'ここで続ける',
  },
  ko: {
    title: 'Hearth는 아직 이 브라우저에서 실행되지 않습니다',
    why: 'Chrome, Edge, Brave 또는 다른 최신 Chromium 브라우저에서 이 페이지를 열거나 앱을 설치하세요.',
    secure: '브라우저는 주소가 https://로 시작하는 페이지에서만 Hearth를 실행합니다.',
    open: 'Hearth에서 열기',
    install: '앱 설치',
    update: 'Hearth에는 iOS 또는 iPadOS 26.4 이상이 필요합니다. 설정 › 일반 › 소프트웨어 업데이트에서 업데이트하세요.',
    home: 'Hearth를 홈 화면에 추가하세요',
    homeHow: '공유를 누르고 “홈 화면에 추가”를 선택한 다음 거기에서 Hearth를 여세요. 거기에서는 이 페이지와 별개의 프로필을 쓰며, 닫혀 있을 때 메시지를 알려 주는 것도 거기에서만 됩니다.',
    invited: '먼저 초대를 복사하세요. 거기에 붙여 넣게 됩니다.',
    copy: '초대 복사',
    copied: '복사됨',
    stay: '여기서 계속',
  },
  'zh-CN': {
    title: 'Hearth 暂不支持此浏览器',
    why: '请在 Chrome、Edge、Brave 或其他较新的 Chromium 浏览器中打开此页，或安装应用。',
    secure: '浏览器只在地址以 https:// 开头的页面上运行 Hearth。',
    open: '在 Hearth 中打开',
    install: '安装应用',
    update: 'Hearth 需要 iOS 或 iPadOS 26.4 或更高版本。请在“设置”›“通用”›“软件更新”中更新此设备。',
    home: '将 Hearth 添加到主屏幕',
    homeHow: '轻点“共享”，再选“添加到主屏幕”，然后从那里打开 Hearth。它在那里有自己的个人资料，与此页面分开；也只有在那里，它才能在关闭时通知你有新消息。',
    invited: '请先复制邀请：你将在那里粘贴它。',
    copy: '复制邀请',
    copied: '已复制',
    stay: '在此继续',
  },
};

const apple = navigator.vendor.startsWith('Apple');
// an iPad says that it is a Mac
const iphone = apple && navigator.maxTouchPoints > 1;

/** Whether this browser lacks what the app needs. Firefox has WebTransport
 * too, but the app was only made for Chromium, which alone says what it is in
 * `userAgentData`, and for Safari, as is every browser of an iPhone. */
export function missing(): boolean {
  return !('WebTransport' in window && (apple || 'userAgentData' in navigator));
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

function make<K extends keyof HTMLElementTagNameMap>(tag: K, text: string): HTMLElementTagNameMap[K] {
  const e = document.createElement(tag);
  e.textContent = text;
  return e;
}

function link(text: string, to: string): HTMLElement {
  const a = make('a', text);
  a.href = to;
  return a;
}

function button(text: string, click: (b: HTMLElement) => void): HTMLElement {
  const b = make('button', text);
  b.onclick = () => click(b);
  return b;
}

const invited = /^#(add|join)\//.test(location.hash);

function show(at: HTMLElement, lang: string, ...what: HTMLElement[]): void {
  document.documentElement.lang = lang;
  const all = document.createElement('div');
  all.append(...what);
  at.className = 'told';
  at.replaceChildren(all);
}

/** Say in `at` what to do instead, with the invitation that led here, if any. */
export function tell(at: HTMLElement): void {
  const lang = speaks();
  const t = texts[lang]!;
  const why = !isSecureContext ? t.secure : iphone ? t.update : t.why;
  const what: HTMLElement[] = [make('h1', t.title), make('p', why)];
  if (!iphone) {
    const site = document.querySelector<HTMLMetaElement>('meta[name="hearth-site"]')?.content;
    if (invited) what.push(link(t.open, `hearth://${location.hash.slice(1)}`));
    if (site) what.push(link(t.install, new URL('start/install/', site).href));
  }
  show(at, lang, ...what);
}

/** On an iPhone, advise in `at` to open Hearth from the home screen: before
 * there is a profile here, which would not be there. Done once the person
 * goes on without, which is asked once. */
export async function advise(at: HTMLElement): Promise<void> {
  const chose = 'hearth-in-tab';
  if (!iphone || matchMedia('(display-mode: standalone)').matches || localStorage.getItem(chose)) return;
  const loading = at.textContent;
  const lang = speaks();
  const t = texts[lang]!;
  const what: HTMLElement[] = [make('h1', t.home), make('p', t.homeHow)];
  if (invited) {
    const copy = async (b: HTMLElement) => {
      await navigator.clipboard.writeText(`hearth://${location.hash.slice(1)}`);
      b.textContent = t.copied;
    };
    what.push(make('p', t.invited), button(t.copy, (b) => void copy(b)));
  }
  await new Promise<void>((go) => show(at, lang, ...what, button(t.stay, () => go())));
  localStorage.setItem(chose, '1');
  at.className = '';
  at.textContent = loading;
}
