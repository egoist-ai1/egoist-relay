import { createHash, randomBytes, randomUUID } from 'node:crypto';
import { execFile } from 'node:child_process';
import { constants } from 'node:fs';
import fs from 'node:fs/promises';
import path from 'node:path';
import { assertSafeDirectory, assertSafeFile, safeOutputName } from './job-store.mjs';
import { fail, looksSecret, OrchError } from './orch-core.mjs';
import { assertReadAllowed } from './policy.mjs';
import { firstError } from './schema.mjs';
import { isStickerProfileAction, isStickerWriteAction, STICKER_INPUT, stickerReconcile } from './tools.mjs';

const MAX_STICKER_BYTES = 256000;
const MAX_EMOJI_BYTES = 65536;
const maxBytesForKind = kind => (kind === 'emoji' ? MAX_EMOJI_BYTES : MAX_STICKER_BYTES);
const DEADLINE_MS = 120000;
const CONTROL = /[\u0000-\u001f\u007f]/;
const STATUS_EMOJI = /^(?:\p{RGI_Emoji}|\p{Extended_Pictographic})$/v;
const localFileError = () => new OrchError('INVALID_INPUT', 'A sticker file failed validation.', { recovery: 'Use a safe WebM basename and a VP9 clip with the required dimensions, alpha flag, no audio, 30 FPS or less, at most 3 seconds, and at most 256000 bytes for stickers or 65536 bytes for custom emoji.' });
const sameEntry = (a, b) => a.dev === b.dev && a.ino === b.ino;
const sameFile = (a, b) => sameEntry(a, b) && a.size === b.size && a.mtimeMs === b.mtimeMs && a.ctimeMs === b.ctimeMs;

function inside(root, directory) {
  const relative = path.relative(root, directory);
  return relative !== '..' && !relative.startsWith(`..${path.sep}`) && !path.isAbsolute(relative);
}

function parseInput(params) {
  if (firstError(STICKER_INPUT, params) || CONTROL.test(params.shortName)) fail('INVALID_INPUT', 'Invalid sticker pack arguments.');
  const { action, shortName, kind, title, directory, items, confirm, emoji } = params;
  if (isStickerProfileAction(action)) {
    if (!emoji || CONTROL.test(emoji) || !STATUS_EMOJI.test(emoji)) fail('INVALID_INPUT', 'Pass one emoji from the named pack.');
    if ([kind, title, directory, items].some(value => value !== undefined) || (!isStickerWriteAction(action) && confirm !== undefined)) fail('INVALID_INPUT', 'Invalid emoji status arguments.');
    return { pack: { action, shortName, emoji }, confirm };
  }
  if (emoji !== undefined) fail('INVALID_INPUT', 'Only profile status actions accept a top-level emoji.');
  const singleUpload = action === 'add' || action === 'replace';
  const upload = action === 'create' || singleUpload;
  const needsTitle = action === 'create' || action === 'rename';
  if (needsTitle ? !title?.trim() || CONTROL.test(title) || looksSecret(title) : title !== undefined) fail('INVALID_INPUT', 'A valid title is required only for create and rename.');
  if (upload) {
    if (!kind || !directory || CONTROL.test(directory) || !path.isAbsolute(directory) || directory.split(/[\\/]/).includes('..') || !items || (singleUpload && items.length !== 1)) fail('INVALID_INPUT', 'Uploads require kind, an absolute directory and items. Add and replace require exactly one item.');
    const names = new Set();
    for (const { file, emoji } of items) {
      const name = file.toLowerCase();
      if (!safeOutputName(file) || !name.endsWith('.webm') || !emoji.trim() || CONTROL.test(emoji) || looksSecret(emoji) || names.has(name)) throw localFileError();
      names.add(name);
    }
  } else if (directory !== undefined || items !== undefined) {
    fail('INVALID_INPUT', 'Only create, add and replace accept upload arguments.');
  }
  return { pack: { action, shortName, ...(kind ? { kind } : {}), ...(title ? { title: title.trim() } : {}) }, directory, items, confirm };
}

async function readClip(directory, file, kind) {
  const target = path.join(directory, file);
  try {
    const before = await assertSafeFile(target);
    if (before.size < 1 || before.size > maxBytesForKind(kind)) throw localFileError();
    const handle = await fs.open(target, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0) | (constants.O_NONBLOCK ?? 0));
    try {
      const opened = await handle.stat();
      if (!opened.isFile() || opened.nlink !== 1 || !sameFile(opened, before)) throw localFileError();
      const bytes = Buffer.alloc(opened.size);
      let offset = 0;
      while (offset < bytes.length) {
        const { bytesRead } = await handle.read(bytes, offset, bytes.length - offset, offset);
        if (!bytesRead) throw localFileError();
        offset += bytesRead;
      }
      if (!sameFile(await handle.stat(), opened) || !sameFile(await assertSafeFile(target), opened)) throw localFileError();
      return bytes;
    } finally { await handle.close(); }
  } catch { throw localFileError(); }
}

// У Matroska и WebM общий демультиплексор ffprobe. Контейнер отличаем по EBML DocType.
function isWebM(bytes) {
  if (bytes.length < 12 || bytes.readUInt32BE(0) !== 0x1a45dfa3) return false;
  let cursor = 4;
  function readVint(stripMarker) {
    const first = bytes[cursor++];
    let marker = 128;
    let width = 1;
    while (marker > 8 && !(first & marker)) { marker >>= 1; width++; }
    if (!(first & marker) || cursor + width - 1 > bytes.length) throw localFileError();
    let value = stripMarker ? first & (marker - 1) : first;
    for (let index = 1; index < width; index++) value = value * 256 + bytes[cursor++];
    return value;
  }
  const size = readVint(true);
  const end = cursor + size;
  if (size > 4096 || end > bytes.length) return false;
  while (cursor < end) {
    const id = readVint(false);
    const length = readVint(true);
    if (cursor + length > end) return false;
    if (id === 0x4282) return length === 4 && bytes.toString('ascii', cursor, cursor + length) === 'webm';
    cursor += length;
  }
  return false;
}

const ratio = value => {
  if (typeof value !== 'string' || !/^\d{1,9}\/\d{1,9}$/.test(value)) return NaN;
  const [numerator, denominator] = value.split('/').map(Number);
  return denominator > 0 ? numerator / denominator : NaN;
};

function runProbe(executable, args, { input, signal, timeout }) {
  const env = Object.fromEntries(['SystemRoot', 'SYSTEMROOT', 'WINDIR', 'windir'].filter(key => process.env[key]).map(key => [key, process.env[key]]));
  const cwd = path.dirname(executable);
  return new Promise((resolve, reject) => {
    const child = execFile(executable, args, { cwd, env, signal, timeout, maxBuffer: 32 * 1024, windowsHide: true }, (error, stdout) => error ? reject(error) : resolve(stdout));
    child.stdin.on('error', () => child.kill());
    child.stdin.end(input);
  });
}

export async function probeStickerVideo(bytes, kind, { signal, stopAt, relayExecutablePath, processRunner = runProbe }) {
  if (!isWebM(bytes)) throw localFileError();
  const executable = path.join(path.dirname(relayExecutablePath), 'runtime', 'media', 'ffprobe.exe');
  const info = await assertSafeFile(executable).catch(() => null);
  if (!info || info.size < 1 || info.size > 512 * 1024 ** 2) fail('UNAVAILABLE', 'The installed Relay ffprobe could not be verified.', { recovery: 'Ask the owner to check the Relay media runtime.', retryable: false });
  signal.throwIfAborted();
  const timeout = Math.min(5000, stopAt - Date.now());
  if (timeout < 1) fail('UNAVAILABLE', 'The sticker pack deadline elapsed before dispatch.');
  let video;
  try {
    const stdout = await processRunner(executable, ['-v', 'error', '-protocol_whitelist', 'pipe', '-f', 'matroska', '-show_streams', '-show_format', '-show_packets',
      '-show_entries', 'stream=codec_name,codec_type,width,height,avg_frame_rate,r_frame_rate:stream_tags=alpha_mode:format=duration:packet=pts_time,duration_time', '-of', 'json', 'pipe:0'],
    { input: bytes, signal, timeout });
    video = JSON.parse(stdout);
  } catch { signal.throwIfAborted(); throw localFileError(); }
  const stream = video?.streams?.[0];
  const w = stream?.width;
  const h = stream?.height;
  const side = kind === 'emoji' ? 100 : 512;
  if (video?.streams?.length !== 1 || stream?.codec_type !== 'video' || stream.codec_name !== 'vp9' || String(stream.tags?.alpha_mode ?? stream.tags?.ALPHA_MODE) !== '1' || w !== side || h !== side) throw localFileError();
  const fps = [ratio(stream.avg_frame_rate), ratio(stream.r_frame_rate)].filter(rate => Number.isFinite(rate) && rate > 0);
  if (!fps.length || fps.some(rate => rate > 30)) throw localFileError();
  if (!Array.isArray(video.packets) || !video.packets.length || video.packets.length > 90) throw localFileError();
  const packets = video.packets.map(packet => ({ start: Number(packet.pts_time), duration: Number(packet.duration_time) })).sort((a, b) => a.start - b.start);
  let end = 0;
  for (let index = 0; index < packets.length; index++) {
    const { start, duration } = packets[index];
    if (!Number.isFinite(start) || start < 0 || (index && start - packets[index - 1].start < 0.032999)) throw localFileError();
    end = Math.max(end, start + (Number.isFinite(duration) && duration > 0 ? duration : 1 / Math.max(...fps)));
  }
  const reported = Number(video.format?.duration);
  const duration = Math.round(1e6 * Math.max(end, Number.isFinite(reported) ? reported : 0)) / 1e6;
  if (!(duration > 0 && duration <= 3)) throw localFileError();
  return { w, h, duration };
}

function checkedRecord(record, pack) {
  const { shortName, title, kind, count, owned } = record ?? {};
  const link = `https://t.me/${kind === 'emoji' ? 'addemoji' : 'addstickers'}/${shortName}`;
  if (record?.type !== 'telegram.sticker_pack' || typeof shortName !== 'string' || shortName.toLowerCase() !== pack.shortName.toLowerCase() || record.id !== `sticker-pack:${shortName}` || record.link !== link ||
      !['sticker', 'emoji'].includes(kind) || (pack.kind && pack.kind !== kind) || typeof title !== 'string' || !title.trim() || title.length > 64 || CONTROL.test(title) || looksSecret(title) ||
      (pack.title && pack.title !== title) || !Number.isSafeInteger(count) || count < 0 || typeof owned !== 'boolean' || (isStickerWriteAction(pack.action) && !owned)) fail('ADAPTER_FAILED', 'Relay returned invalid sticker pack evidence.');
  const data = { type: record.type, id: record.id, title, shortName, kind, count, owned, link };
  if (pack.action === 'delete') {
    if (record.deleted !== true) fail('ADAPTER_FAILED', 'Relay did not verify that Telegram deleted the sticker pack.');
    data.deleted = true;
  }
  if (isStickerProfileAction(pack.action)) {
    const { emoji, active } = record.profileStatus ?? {};
    if (kind !== 'emoji' || !owned || emoji !== pack.emoji || typeof active !== 'boolean' || (isStickerWriteAction(pack.action) && !active)) fail('ADAPTER_FAILED', 'Relay returned invalid emoji status evidence.');
    data.profileStatus = { emoji, active };
  }
  return data;
}

const STATE_CODES = { auth_required: 'AUTH_REQUIRED', challenge_required: 'CHALLENGE_REQUIRED', rate_limited: 'RATE_LIMITED', unsupported: 'UNSUPPORTED' };
const DEFINITE = new Set(['INVALID_INPUT', 'STICKER_UPLOAD_INVALID', 'NOT_FOUND', 'ACCESS_DENIED', 'ACCOUNT_RESTRICTED', 'UNSUPPORTED', 'AUTH_REQUIRED', 'CHALLENGE_REQUIRED', 'RATE_LIMITED', 'FLOOD_WAIT', 'PROVIDER_BUSY', 'BUSY']);
const BRIDGE_CODES = new Set(['APP_BRIDGE_UNAVAILABLE', 'BRIDGE_FRAME_TOO_LARGE', 'BRIDGE_IDENTITY_UNCONFIRMED', 'BRIDGE_RUNTIME_CHANGED', 'BRIDGE_SERVER_UNCONFIRMED', 'BRIDGE_METADATA_INVALID', 'BRIDGE_TOKEN_INVALID', 'BRIDGE_TIMEOUT', 'BRIDGE_REPLY_LOST', 'BRIDGE_PROTOCOL_INVALID']);

function bridgeFailure(error, dispatchedMutation, action) {
  const raw = error?.code;
  if (raw === 'PREMIUM_REQUIRED') return new OrchError(raw, 'Telegram rejected the emoji status because it requires Premium.');
  if (dispatchedMutation && (error?.completionUncertain === true || !DEFINITE.has(raw))) return new OrchError('ADAPTER_FAILED', 'Telegram update interrupted after dispatch.', { recovery: stickerReconcile(action), retryable: false, completionUncertain: true });
  if (error instanceof OrchError) return error;
  if (raw === 'CANCELLED' || raw === 'DEADLINE_EXCEEDED' || error?.name === 'TimeoutError') return new OrchError('UNAVAILABLE', 'The sticker pack request was interrupted before dispatch.', { recovery: 'Check social_status before repeating the request.' });
  if (raw === 'STICKER_UPLOAD_INVALID') return new OrchError('INVALID_INPUT', 'Relay could not verify the staged sticker files.', { recovery: 'Check the local WebM clips and run the confirmed operation again.' });
  const code = BRIDGE_CODES.has(raw) ? 'BRIDGE_UNAVAILABLE' : raw === 'FLOOD_WAIT' ? 'RATE_LIMITED' : raw === 'PROVIDER_BUSY' ? 'BUSY' : DEFINITE.has(raw) || raw === 'STALE_ACCOUNT' ? raw : 'ADAPTER_FAILED';
  return new OrchError(code, 'Telegram sticker pack request failed.', { recovery: code === 'NOT_FOUND' ? 'Check shortName and read the exact sticker pack with action=get.' : 'Check social_status and the exact sticker pack before repeating a write.', retryAfterMs: error?.retryAfterMs });
}

function sameAccount(candidate, expected) {
  return candidate?.accountRef === expected.accountRef && candidate?.accountEpoch === expected.accountEpoch;
}

async function runPack(bridge, pack, expectedAccount, { signal, stopAt, onDispatch }) {
  signal.throwIfAborted();
  if (stopAt - Date.now() < 1000) fail('UNAVAILABLE', 'The sticker pack deadline elapsed before dispatch.');
  let proved = false;
  let scoped = false;
  let record;
  let done = false;
  await bridge.call('run', { provider: 'telegram', operation: 'sticker_pack', input: { stickerPack: pack }, jobId: randomUUID(), expectedAccount }, { signal, onDispatch,
    onEvent(event) {
      if (event.kind === 'status') {
        const current = event.providers?.find(item => item.provider === 'telegram');
        if (current?.state !== 'ready' || !sameAccount(current, expectedAccount)) fail('STALE_ACCOUNT', 'The Telegram account changed.');
        proved = true;
      } else if (event.kind === 'scope') {
        if (!proved || !sameAccount(event, expectedAccount)) fail('STALE_ACCOUNT', 'The Telegram account changed.');
        scoped = true;
      } else if (!scoped || ((event.accountRef !== undefined || event.accountEpoch !== undefined) && !sameAccount(event, expectedAccount))) {
        fail('STALE_ACCOUNT', 'Relay did not prove the sticker pack account scope.');
      } else if (event.kind === 'records' && !record && !event.partial && event.records?.length === 1) {
        record = checkedRecord(event.records[0], pack);
      } else if (event.kind === 'done' && event.outcome === 'results' && event.count === 1 && !event.partial && record) {
        done = true;
      } else fail('ADAPTER_FAILED', 'Relay returned invalid sticker pack evidence.');
    },
  });
  if (!done) fail('ADAPTER_FAILED', 'Relay did not provide a terminal sticker pack result.');
  return record;
}

export function createStickerPack({ stateRoot, relayExecutablePath, getPolicy, bridge, gate, probe = probeStickerVideo }) {
  const writes = new Set();
  return async function stickerPack(params, { signal: caller } = {}) {
    const { pack, directory, items, confirm } = parseInput(params);
    const policy = getPolicy();
    const mutation = isStickerWriteAction(pack.action);
    const profileStatus = isStickerProfileAction(pack.action);
    const writeKey = profileStatus ? 'profile.status' : pack.shortName.toLowerCase();
    if (mutation) {
      if (!policy.telegramStickers?.enabled) fail('POLICY_DENIED', 'Telegram sticker pack updates are disabled by owner policy.');
      if (profileStatus && !policy.telegramStickers.profileStatusEnabled) fail('POLICY_DENIED', 'Telegram emoji status updates are disabled by owner policy.');
      if (confirm !== true) fail('CONFIRMATION_REQUIRED', 'Telegram updates need confirm=true.', { recovery: 'Ask the owner to confirm the exact Telegram update.' });
      if (writes.has(writeKey)) fail('BUSY', 'A Telegram update is already in progress for this target.', { recovery: stickerReconcile(pack.action) });
    } else assertReadAllowed(policy);
    let source;
    if (items) {
      source = path.resolve(directory);
      const root = policy.telegramStickers.allowedRoots.find(allowed => inside(allowed, source));
      if (!root) fail('POLICY_DENIED', 'The sticker directory is outside the owner-approved roots.');
      try { await assertSafeDirectory(source); } catch { throw localFileError(); }
    }
    if (mutation && writes.has(writeKey)) fail('BUSY', 'A Telegram update is already in progress for this target.', { recovery: stickerReconcile(pack.action) });
    if (mutation) writes.add(writeKey);
    const deadline = AbortSignal.timeout(DEADLINE_MS);
    const signal = caller ? AbortSignal.any([deadline, caller]) : deadline;
    const stopAt = Date.now() + DEADLINE_MS;
    let dispatched = false;
    let spool;
    const staged = [];
    try {
      signal.throwIfAborted();
      const status = await bridge.call('status', {}, { signal });
      const selected = status?.providers?.find(item => item.provider === 'telegram');
      if (selected?.state !== 'ready') fail(STATE_CODES[selected?.state] ?? 'BRIDGE_UNAVAILABLE', 'Telegram sticker packs need a ready Relay account.', { recovery: 'Check Telegram in social_status.' });
      if (!Array.isArray(selected.operations) || !selected.operations.includes('sticker_pack')) fail('UNSUPPORTED', 'Relay does not advertise Telegram sticker pack operations.', { recovery: 'Use a Relay build that advertises sticker_pack.' });
      if (typeof selected.accountRef !== 'string' || !/^[a-z0-9_.:-]{1,128}$/i.test(selected.accountRef) || !['string', 'number'].includes(typeof selected.accountEpoch) || !String(selected.accountEpoch) || String(selected.accountEpoch).length > 128) fail('STALE_ACCOUNT', 'Relay did not prove a Telegram account.');
      const expectedAccount = { accountRef: selected.accountRef, accountEpoch: selected.accountEpoch };
      return await gate.run(async () => {
        signal.throwIfAborted();
        let prior;
        if (pack.action === 'delete' || pack.action === 'replace') {
          prior = await runPack(bridge, { action: 'get', shortName: pack.shortName }, expectedAccount, { signal, stopAt });
          if (!prior.owned) fail('ACCESS_DENIED', 'This update requires a sticker pack created by the selected Telegram account.');
          if (pack.kind && pack.kind !== prior.kind) fail('INVALID_INPUT', 'The named sticker pack has a different kind.');
          pack.shortName = prior.shortName;
          pack.kind = prior.kind;
        }
        if (items) {
          const parent = await assertSafeDirectory(path.join(stateRoot, 'sticker-uploads'), { create: true });
          pack.uploadKey = randomBytes(16).toString('hex');
          const directory = path.join(parent.path, pack.uploadKey);
          await fs.mkdir(directory, { mode: 0o700 });
          spool = await assertSafeDirectory(directory);
          pack.items = [];
          for (const { file, emoji } of items) {
            signal.throwIfAborted();
            const bytes = await readClip(source, file, pack.kind);
            const checked = await probe(bytes, pack.kind, { signal, stopAt, relayExecutablePath });
            const target = path.join(spool.path, `${pack.items.length}.webm`);
            const handle = await fs.open(target, 'wx', 0o600);
            try {
              staged.push({ target, identity: await handle.stat() });
              await handle.writeFile(bytes);
            } finally { await handle.close(); }
            pack.items.push({ bytes: bytes.length, ...checked, sha256: createHash('sha256').update(bytes).digest('hex'), emoji });
          }
        }
        const record = await runPack(bridge, pack, expectedAccount, { signal, stopAt, onDispatch: () => { dispatched = true; } });
        if (pack.action === 'replace' && record.count !== prior.count) fail('ADAPTER_FAILED', 'The sticker count changed after replacement.');
        return { ok: true, data: record };
      }, signal);
    } catch (error) {
      throw bridgeFailure(error, mutation && dispatched, pack.action);
    } finally {
      try {
        if (spool && sameEntry(spool.stat, (await assertSafeDirectory(spool.path)).stat)) {
          for (const { target, identity } of staged) {
            const current = await assertSafeFile(target, { optional: true });
            if (current && sameEntry(current, identity)) await fs.unlink(target);
          }
          await fs.rmdir(spool.path);
        }
      } catch { /* Не трогаем подменённые файлы и каталоги. */ }
      finally { if (mutation) writes.delete(writeKey); }
    }
  };
}
