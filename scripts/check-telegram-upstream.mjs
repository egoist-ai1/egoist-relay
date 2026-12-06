import { readFile } from 'node:fs/promises';

const WEB_A_API = 'https://api.github.com/repos/Ajaxy/telegram-tt';
const WEB_A_RAW = 'https://raw.githubusercontent.com/Ajaxy/telegram-tt';
const DESKTOP_API = 'https://api.github.com/repos/telegramdesktop/tdesktop';
const REQUEST_TIMEOUT_MS = 15000;
const SHA = /^[a-f0-9]{40}$/;
const VERSION = /^\d+\.\d+\.\d+$/;

async function readJson(path) {
  return JSON.parse(await readFile(path, 'utf8'));
}

async function request(url) {
  const response = await fetch(url, {
    headers: { 'User-Agent': 'Beresta-Upstream-Check' },
    redirect: 'error',
    signal: globalThis.AbortSignal.timeout(REQUEST_TIMEOUT_MS),
  });
  if (!response.ok) throw new Error(`${new URL(url).pathname}: HTTP ${response.status}`);
  return response;
}

async function requestJson(url) {
  return (await request(url)).json();
}

function validateCommit(commit) {
  if (typeof commit !== 'string' || !SHA.test(commit)) throw new Error('Ожидается полный Git SHA Web A');
}

function validateWebA({ commit, version, layer }) {
  validateCommit(commit);
  if (typeof version !== 'string' || !VERSION.test(version) || !Number.isSafeInteger(layer) || layer <= 0) {
    throw new Error('Некорректная версия или слой API Web A');
  }
}

function validateDesktop(tag) {
  if (typeof tag !== 'string' || !tag.startsWith('v') || !VERSION.test(tag.slice(1))) {
    throw new Error('Некорректный стабильный тег Telegram Desktop');
  }
}

async function getWebA() {
  const { sha: commit } = await requestJson(`${WEB_A_API}/commits/master`);
  validateCommit(commit);
  const [packageInfo, layerFile] = await Promise.all([
    requestJson(`${WEB_A_RAW}/${commit}/package.json`),
    request(`${WEB_A_RAW}/${commit}/src/lib/gramjs/tl/AllTLObjects.ts`).then((response) => response.text()),
  ]);
  const layer = Number(layerFile.match(/^export const LAYER = (\d+);$/m)?.[1]);
  return { commit, version: packageInfo.version, layer };
}

async function getDesktopTag() {
  const release = await requestJson(`${DESKTOP_API}/releases/latest`);
  if (release.prerelease !== false || release.draft !== false) {
    throw new Error('Официальный ответ Desktop содержит предварительный выпуск');
  }
  return release.tag_name;
}

async function loadCurrent(offlinePath) {
  if (offlinePath) return readJson(offlinePath);
  const [webA, desktop] = await Promise.all([getWebA(), getDesktopTag()]);
  return { webA, desktop };
}

async function main() {
  const args = process.argv.slice(2);
  const isOffline = args.length === 2 && args[0] === '--offline' && args[1].length > 0;
  if (args.length && !isOffline) {
    throw new Error('Команда: node scripts/check-telegram-upstream.mjs [--offline <снимок.json>]');
  }
  const pin = await readJson(new URL('./telegram-weba-pin.json', import.meta.url));
  validateWebA(pin.base);
  validateWebA(pin.target);
  validateDesktop(pin.desktopReference);
  const current = await loadCurrent(isOffline ? args[1] : undefined);
  validateWebA(current.webA);
  validateDesktop(current.desktop);
  const isTargetCommit = current.webA.commit === pin.target.commit;
  if (isTargetCommit && (current.webA.version !== pin.target.version || current.webA.layer !== pin.target.layer)) {
    throw new Error('Версия или слой не совпадает с закреплённым коммитом Web A');
  }
  console.log(JSON.stringify({
    source: isOffline ? 'offline' : 'official',
    webA: {
      base: pin.base,
      target: pin.target,
      current: current.webA,
      changed: !isTargetCommit,
    },
    desktop: {
      reference: pin.desktopReference,
      current: current.desktop,
      changed: current.desktop !== pin.desktopReference,
    },
  }, null, 2));
}

main().catch((error) => {
  console.error(error.message);
  process.exitCode = 1;
});
