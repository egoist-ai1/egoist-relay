import { Api as GramJs } from '../../../lib/gramjs';
import { RPCError } from '../../../lib/gramjs/errors';

import parseEmojiOnlyString from '../../../util/emoji/parseEmojiOnlyString';
import { pause } from '../../../util/schedulers';
import { downloadResearchSticker, uploadFile } from './client';

const SHORT_NAME_PATTERN = /^(?!.*__)[A-Za-z][A-Za-z0-9_]{0,63}$/;
const MAX_TITLE_LENGTH = 64;
const MAX_EMOJI_LENGTH = 48;
const MAX_ITEMS = 12;
const MAX_STICKER_BYTES = 256000;
const MAX_EMOJI_BYTES = 65536;
const MAX_DURATION_SECONDS = 3;
const REPLACEMENT_READ_DELAYS = [0, 300, 900, 1800];
const VIDEO_MIME = 'video/webm';
const EBML_HEADER = [0x1a, 0x45, 0xdf, 0xa3];
const SIZE_BY_KIND = { sticker: 512, emoji: 100 } as const;
type PackKind = keyof typeof SIZE_BY_KIND;
type PackItem = { w: number; h: number; duration: number; emoji: string; buffer: Uint8Array<ArrayBuffer> };
type ProfileStatusInput = {
  action: 'profile_status_get' | 'profile_status_set';
  shortName: string;
  kind?: 'emoji';
  emoji: string;
};
type PackInput = ProfileStatusInput | ({ shortName: string } & (
  { action: 'get'; kind?: PackKind }
  | { action: 'delete'; kind?: PackKind }
  | { action: 'rename'; kind?: PackKind; title: string }
  | { action: 'add' | 'replace'; kind: PackKind; items: unknown[] }
  | { action: 'create'; kind: PackKind; title: string; items: unknown[] }
));
type SendRequest = <T extends GramJs.AnyRequest>(request: T, shouldCommit?: boolean) => Promise<T['__response']>;

export async function runStickerPack(value: unknown, sendRequest: SendRequest, checkJob: () => void) {
  const input = parseInput(value);
  const items = input.action === 'create' || input.action === 'add' || input.action === 'replace'
    ? await Promise.all(input.items.map((item) => readVideo(
      item, SIZE_BY_KIND[input.kind], input.kind === 'emoji' ? MAX_EMOJI_BYTES : MAX_STICKER_BYTES,
    ))) : [];
  checkJob();

  if (input.action === 'create') {
    if (!await sendRequest(new GramJs.stickers.CheckShortName({ shortName: input.shortName }))) {
      throw new Error('IDEMPOTENCY_CONFLICT');
    }
    const stickers = [];
    for (const item of items) {
      stickers.push(await uploadVideo(item, input.kind, sendRequest, checkJob));
    }
    return buildRecord(await sendRequest(new GramJs.stickers.CreateStickerSet({
      userId: new GramJs.InputUserSelf(), title: input.title, shortName: input.shortName,
      stickers, emojis: input.kind === 'emoji' ? true : undefined,
    }), true), input);
  }

  const existing = await fetchStickerSet(input.shortName, sendRequest);
  if (!(existing instanceof GramJs.messages.StickerSet)) throw new Error('ADAPTER_FAILED');
  const record = buildRecord(existing, input);
  if (input.action === 'get') return record;
  if (!record.owned) throw new Error('ACCESS_DENIED');

  if ('emoji' in input) {
    if (record.kind !== 'emoji') throw new Error('INVALID_INPUT');
    const profileStatus = await readOrSetProfileStatus(input, existing.documents, sendRequest);
    return { ...record, profileStatus };
  }

  const { id, accessHash } = existing.set;
  const stickerset = new GramJs.InputStickerSetID({ id, accessHash });
  if (input.action === 'rename') {
    return buildRecord(await sendRequest(new GramJs.stickers.RenameStickerSet({
      stickerset, title: input.title,
    }), true), input);
  }

  if (input.action === 'delete') {
    const deleted = await sendRequest(new GramJs.stickers.DeleteStickerSet({ stickerset }), true);
    if (deleted !== true) throw new Error('ADAPTER_FAILED');
    await verifyStickerSetAbsent(record.shortName, sendRequest);
    return { ...record, deleted: true };
  }

  const { documents } = existing;
  // Telegram хранит тип медиа у каждого документа, а не у набора.
  if (!record.count || documents.length !== record.count
    || documents.some((doc) => !(doc instanceof GramJs.Document) || doc.mimeType !== VIDEO_MIME)) {
    throw new Error('INVALID_INPUT');
  }
  if (input.action === 'replace') {
    const [item] = items;
    const previous = findStickerByEmoji(existing, item.emoji);
    if (previous.size === BigInt(item.buffer.byteLength)) {
      const bytes = await downloadResearchSticker(previous, checkJob);
      if (bytes?.byteLength !== item.buffer.byteLength) throw new Error('ADAPTER_FAILED');
      if (bytes.every((byte, index) => byte === item.buffer[index])) {
        return record;
      }
    }
    const newSticker = await uploadVideo(item, input.kind, sendRequest, checkJob);
    const newDocument = newSticker.document;
    if (!(newDocument instanceof GramJs.InputDocument) || newDocument.id === previous.id) {
      throw new Error('IDEMPOTENCY_CONFLICT');
    }
    const committed = await sendRequest(new GramJs.stickers.ReplaceSticker({
      sticker: toInputDocument(previous), newSticker,
    }), true);
    const verify = (result: GramJs.messages.TypeStickerSet) => verifyReplacement(
      result, input, existing, previous.id, newDocument.id, item.emoji,
    );
    const confirmed = verify(committed);
    if (confirmed) return confirmed;

    for (const delay of REPLACEMENT_READ_DELAYS) {
      if (delay) await pause(delay);
      checkJob();
      const fresh = verify(await fetchStickerSet(record.shortName, sendRequest));
      if (fresh) return fresh;
    }
    throw new Error('ADAPTER_FAILED');
  }
  const sticker = await uploadVideo(items[0], input.kind, sendRequest, checkJob);
  return buildRecord(await sendRequest(new GramJs.stickers.AddStickerToSet({ stickerset, sticker }), true), input);
}

function verifyReplacement(
  updated: GramJs.messages.TypeStickerSet,
  input: PackInput,
  existing: GramJs.messages.StickerSet,
  previousId: bigint,
  replacementId: bigint,
  emoji: string,
) {
  if (!(updated instanceof GramJs.messages.StickerSet) || updated.set.id !== existing.set.id
    || updated.set.shortName.toLowerCase() !== input.shortName.toLowerCase()
    || updated.set.creator !== true || Boolean(updated.set.emojis) !== Boolean(existing.set.emojis)
    || updated.set.count !== existing.set.count || updated.documents.length !== existing.documents.length
    || updated.documents.some((document) => document.id === previousId)) {
    return undefined;
  }
  const updatedIds = new Set(updated.documents.map((document) => document.id));
  if (updatedIds.size !== updated.documents.length
    || existing.documents.some((document) => document.id !== previousId && !updatedIds.has(document.id))) {
    return undefined;
  }
  const ids = findStickerIdsByEmoji(updated, emoji);
  if (ids.size !== 1 || !ids.has(replacementId)
    || !updated.documents.some((document) => (
      document instanceof GramJs.Document && document.id === replacementId && document.mimeType === VIDEO_MIME
    ))) {
    return undefined;
  }
  return buildRecord(updated, input);
}
function fetchStickerSet(shortName: string, sendRequest: SendRequest) {
  return sendRequest(new GramJs.messages.GetStickerSet({
    stickerset: new GramJs.InputStickerSetShortName({ shortName }), hash: 0,
  }));
}

async function verifyStickerSetAbsent(shortName: string, sendRequest: SendRequest) {
  try {
    await fetchStickerSet(shortName, sendRequest);
  } catch (error) {
    if (error instanceof RPCError && error.code === 400 && error.errorMessage === 'STICKERSET_INVALID') return;
    throw error;
  }
  throw new Error('ADAPTER_FAILED');
}

function findStickerIdsByEmoji(set: GramJs.messages.StickerSet, emoji: string) {
  const selector = normalizeEmoji(emoji);
  const matches = new Set(set.packs.filter((pack) => normalizeEmoji(pack.emoticon) === selector)
    .flatMap((pack) => pack.documents));
  const documents = set.documents.filter((document) => document instanceof GramJs.Document);
  for (const document of documents) {
    if (document.attributes.some((attribute) => (
      attribute instanceof GramJs.DocumentAttributeSticker || attribute instanceof GramJs.DocumentAttributeCustomEmoji
    ) && normalizeEmoji(attribute.alt) === selector)) {
      matches.add(document.id);
    }
  }
  return matches;
}

function findStickerByEmoji(set: GramJs.messages.StickerSet, emoji: string) {
  const matches = findStickerIdsByEmoji(set, emoji);
  if (!matches.size) throw new Error('NOT_FOUND');
  if (matches.size !== 1) throw new Error('INVALID_INPUT');
  const previous = set.documents.find((document) => matches.has(document.id));
  if (!(previous instanceof GramJs.Document)) throw new Error('ADAPTER_FAILED');
  return previous;
}

function toInputDocument(document: GramJs.Document) {
  const { id, accessHash, fileReference } = document;
  return new GramJs.InputDocument({ id, accessHash, fileReference });
}

export function getStickerPackErrorCode(message: string, fallback: string) {
  if (message === 'STICKERSET_INVALID') return 'NOT_FOUND';
  if (message === 'PREMIUM_ACCOUNT_REQUIRED') return 'PREMIUM_REQUIRED';
  if (message === 'PACK_SHORT_NAME_OCCUPIED' || message === 'IDEMPOTENCY_CONFLICT') return 'IDEMPOTENCY_CONFLICT';
  if (/^(STICKERSET_NOT_OWNED|STICKERSET_OWNER_REQUIRED|ACCESS_DENIED|USER_NOT_PARTICIPANT)$/.test(message)) {
    return 'ACCESS_DENIED';
  }
  if (/^PACK_(SHORT_NAME|TITLE)_INVALID$/.test(message) || /^STICKER_(EMOJI|FILE|VIDEO|GIF|PNG|TGS)_/.test(message)
    || ['STICKERS_EMPTY', 'STICKERPACK_STICKERS_TOO_MUCH', 'STICKERS_TOO_MUCH', 'DOCUMENT_INVALID'].includes(message)) {
    return 'INVALID_INPUT';
  }
  return fallback === 'PLATFORM_ERROR' ? 'ADAPTER_FAILED' : fallback;
}

async function readOrSetProfileStatus(
  input: ProfileStatusInput, documents: GramJs.TypeDocument[], sendRequest: SendRequest,
) {
  const { emoji, action } = input;
  const selector = normalizeEmoji(emoji);
  const matches = documents.filter((document): document is GramJs.Document => document instanceof GramJs.Document
    && document.attributes.some((attribute) => attribute instanceof GramJs.DocumentAttributeCustomEmoji
      && normalizeEmoji(attribute.alt) === selector));
  if (!matches.length) throw new Error('NOT_FOUND');
  if (matches.length !== 1) throw new Error('INVALID_INPUT');

  const documentId = matches[0].id;
  const status = await getOwnEmojiStatus(sendRequest);
  if (action === 'profile_status_get') {
    const active = status?.documentId === documentId
      && (status.until === undefined || status.until > Date.now() / 1000);
    return { emoji, active };
  }

  if (status?.documentId !== documentId || status.until !== undefined) {
    await sendRequest(new GramJs.account.UpdateEmojiStatus({
      emojiStatus: new GramJs.EmojiStatus({ documentId }),
    }), true);
    const updated = await getOwnEmojiStatus(sendRequest);
    if (updated?.documentId !== documentId || updated.until !== undefined) throw new Error('ADAPTER_FAILED');
  }
  return { emoji, active: true };
}

async function getOwnEmojiStatus(sendRequest: SendRequest) {
  const users = await sendRequest(new GramJs.users.GetUsers({ id: [new GramJs.InputUserSelf()] }));
  const [user] = users;
  if (users.length !== 1 || !(user instanceof GramJs.User) || !user.self) throw new Error('ADAPTER_FAILED');
  return user.emojiStatus instanceof GramJs.EmojiStatus ? user.emojiStatus : undefined;
}

export function isStickerPackCommitUncertain(error: unknown) {
  if (error && typeof error === 'object' && 'completionUncertain' in error) {
    return error.completionUncertain === true;
  }
  // Отказы 4xx от Telegram определённые. На обрыве или 5xx изменение могло примениться.
  return !(error instanceof RPCError && error.code >= 400 && error.code < 500);
}

function buildRecord(result: GramJs.messages.TypeStickerSet, input: PackInput) {
  if (!(result instanceof GramJs.messages.StickerSet)) throw new Error('ADAPTER_FAILED');
  const { set } = result;
  const kind: PackKind = set.emojis ? 'emoji' : 'sticker';
  if (set.shortName.toLowerCase() !== input.shortName.toLowerCase()
    || !SHORT_NAME_PATTERN.test(set.shortName) || !Number.isSafeInteger(set.count) || set.count < 0) {
    throw new Error('ADAPTER_FAILED');
  }
  if (set.masks || (input.kind && kind !== input.kind)) throw new Error('INVALID_INPUT');
  return {
    type: 'telegram.sticker_pack', id: `sticker-pack:${set.shortName}`,
    title: set.title, shortName: set.shortName, kind, count: set.count, owned: set.creator === true,
    link: `https://t.me/${kind === 'emoji' ? 'addemoji' : 'addstickers'}/${set.shortName}`,
  };
}

async function uploadVideo(item: PackItem, kind: PackKind, sendRequest: SendRequest, checkJob: () => void) {
  checkJob();
  const onProgress = Object.defineProperty(() => {}, 'isCanceled', {
    get() {
      try {
        checkJob();
        return false;
      } catch {
        return true;
      }
    },
  });
  const { w, h, duration, emoji, buffer } = item;
  const fileName = 'sticker.webm';
  const file = await uploadFile(new File([buffer], fileName, { type: VIDEO_MIME }), onProgress)
    .finally(checkJob);
  const isSticker = kind === 'sticker';
  // Для набора эмодзи Telegram принимает обычный WebM-документ и сам назначает атрибут эмодзи
  const attributes = isSticker ? [
    new GramJs.DocumentAttributeVideo({ w, h, duration, nosound: true, videoCodec: 'vp9' }),
    new GramJs.DocumentAttributeSticker({ alt: emoji, stickerset: new GramJs.InputStickerSetEmpty() }),
    new GramJs.DocumentAttributeImageSize({ w, h }),
  ] : [new GramJs.DocumentAttributeFilename({ fileName })];
  const media = await sendRequest(new GramJs.messages.UploadMedia({
    peer: new GramJs.InputPeerSelf(),
    media: new GramJs.InputMediaUploadedDocument({
      file, mimeType: VIDEO_MIME, nosoundVideo: isSticker ? true : undefined, attributes,
    }),
  }));
  if (!(media instanceof GramJs.MessageMediaDocument) || !(media.document instanceof GramJs.Document)
    || media.document.mimeType !== VIDEO_MIME) {
    throw new Error('ADAPTER_FAILED');
  }
  return new GramJs.InputStickerSetItem({ document: toInputDocument(media.document), emoji });
}

function parseInput(value: unknown): PackInput {
  if (!isRecord(value)) throw new Error('INVALID_INPUT');
  const { action, shortName, kind, title, items, emoji } = value;
  if (typeof shortName !== 'string' || !SHORT_NAME_PATTERN.test(shortName)) throw new Error('INVALID_INPUT');
  if (action === 'profile_status_get' || action === 'profile_status_set') {
    if ((kind !== undefined && kind !== 'emoji')
      || Object.keys(value).some((key) => !['action', 'shortName', 'kind', 'emoji'].includes(key))
      || typeof emoji !== 'string' || emoji.length > MAX_EMOJI_LENGTH || hasControl(emoji)
      || (parseEmojiOnlyString(emoji) !== 1 && parseEmojiOnlyString(normalizeEmoji(emoji)) !== 1)) {
      throw new Error('INVALID_INPUT');
    }
    return { action, shortName, kind, emoji };
  }
  if (typeof action !== 'string' || !['get', 'create', 'add', 'rename', 'delete', 'replace'].includes(action)
    || Object.keys(value).some((key) => !['action', 'shortName', 'kind', 'title', 'items'].includes(key))
    || (kind !== undefined && kind !== 'sticker' && kind !== 'emoji')) {
    throw new Error('INVALID_INPUT');
  }
  if (action === 'get' || action === 'add' || action === 'delete' || action === 'replace') {
    if (title !== undefined) throw new Error('INVALID_INPUT');
  } else if (typeof title !== 'string' || !title || title.trim() !== title || title.length > MAX_TITLE_LENGTH
    || hasControl(title)) {
    throw new Error('INVALID_INPUT');
  }
  if (action === 'get' || action === 'rename' || action === 'delete') {
    if (items !== undefined) throw new Error('INVALID_INPUT');
  } else if (!kind || !Array.isArray(items) || items.length < 1
    || items.length > (action === 'create' ? MAX_ITEMS : 1)) {
    throw new Error('INVALID_INPUT');
  }
  return value as PackInput;
}

async function readVideo(value: unknown, size: number, maxBytes: number): Promise<PackItem> {
  if (!isRecord(value)
    || Object.keys(value).some((key) => !['bytes', 'w', 'h', 'duration', 'sha256', 'emoji', 'data'].includes(key))) {
    throw new Error('INVALID_INPUT');
  }
  const { bytes, w, h, duration, sha256, emoji, data } = value;
  if (typeof bytes !== 'number' || !Number.isSafeInteger(bytes) || bytes <= EBML_HEADER.length || bytes > maxBytes
    || w !== size || h !== size
    || typeof duration !== 'number' || !Number.isFinite(duration) || duration <= 0 || duration > MAX_DURATION_SECONDS
    || typeof sha256 !== 'string' || !/^[a-f0-9]{64}$/.test(sha256)
    || typeof emoji !== 'string' || emoji.length > MAX_EMOJI_LENGTH || hasControl(emoji) || !parseEmojiOnlyString(emoji)
    || typeof data !== 'string' || data.length !== 4 * Math.ceil(bytes / 3) || !/^[a-z\d+/]+={0,2}$/i.test(data)) {
    throw new Error('INVALID_INPUT');
  }
  let decoded: string;
  try {
    decoded = atob(data);
  } catch {
    throw new Error('INVALID_INPUT');
  }
  const buffer = Uint8Array.from(decoded, (character) => character.charCodeAt(0));
  if (buffer.length !== bytes || EBML_HEADER.some((byte, index) => buffer[index] !== byte)) {
    throw new Error('INVALID_INPUT');
  }
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', buffer));
  const hex = Array.from(digest, (byte) => byte.toString(16).padStart(2, '0')).join('');
  if (hex !== sha256) throw new Error('INVALID_INPUT');
  return { w, h, duration, emoji, buffer };
}

function normalizeEmoji(emoji: string) {
  return emoji.replace(/[\uFE0E\uFE0F]/g, '');
}

function hasControl(text: string) {
  return Array.from(text).some((character) => {
    const code = character.charCodeAt(0);
    return code < 32 || (code >= 127 && code <= 159);
  });
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value && typeof value === 'object' && !Array.isArray(value));
}
