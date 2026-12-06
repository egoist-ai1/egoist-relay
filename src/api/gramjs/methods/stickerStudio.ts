import { RPCError } from '../../../lib/gramjs/errors';
import { Api as GramJs } from '../../../lib/gramjs/tl';

import parseEmojiOnlyString from '../../../util/emoji/parseEmojiOnlyString';
import { getResearchAccountBinding, invokeRequest, uploadFile } from './client';

export type StickerStudioKind = 'sticker' | 'emoji';

export type StickerStudioTarget =
  | { type: 'create'; title: string; shortName: string; kind?: StickerStudioKind }
  | { type: 'add'; shortName: string; kind?: StickerStudioKind };

export type StickerStudioManageAction =
  | { type: 'rename'; shortName: string; title: string }
  | { type: 'delete'; shortName: string };

export type StickerStudioError =
  | 'invalidImage' | 'invalidVideo' | 'invalidEmoji' | 'invalidTitle' | 'invalidName' | 'occupied' | 'notOwned'
  | 'stale' | 'busy' | 'failed' | 'unconfirmed' | 'limit';

const SIZE_BY_KIND: Record<StickerStudioKind, number> = { sticker: 512, emoji: 100 };
const STATIC_MAX_BYTES = 512 * 1024;
const WEBM_MAX_BYTES: Record<StickerStudioKind, number> = { sticker: 256_000, emoji: 65_536 };
const EBML_HEADER = [0x1a, 0x45, 0xdf, 0xa3];
const MAX_VIDEO_DURATION = 3;
const EXPIRY = 5 * 60 * 1000;
const NAME_PATTERN = /^(?!.*__)[A-Za-z][A-Za-z0-9_]{0,63}$/;

type Staged = {
  binding: string;
  ticket: string;
  expires: number;
  kind: StickerStudioKind;
  request: GramJs.stickers.CreateStickerSet | GramJs.stickers.AddStickerToSet;
};

const staged = new Map<string, Staged>();
const active = new Set<string>();

function errorResult(error: unknown, didCommit = false): { error: StickerStudioError } {
  const code = error instanceof RPCError ? error.errorMessage : undefined;
  if (code === 'STICKERSET_INVALID') return { error: 'notOwned' };
  if (code === 'PACK_SHORT_NAME_OCCUPIED') return { error: 'occupied' };
  if (code === 'PACK_SHORT_NAME_INVALID') return { error: 'invalidName' };
  if (code === 'PACK_TITLE_INVALID') return { error: 'invalidTitle' };
  if (code === 'STICKER_EMOJI_INVALID') return { error: 'invalidEmoji' };
  if (code && /^STICKER_VIDEO_/.test(code)) return { error: 'invalidVideo' };
  if (code && /^STICKER_(FILE_|PNG_)/.test(code)) return { error: 'invalidImage' };
  if (code === 'STICKERS_TOO_MUCH' || code === 'STICKERPACK_STICKERS_TOO_MUCH' || code?.startsWith('FLOOD_WAIT')) {
    return { error: 'limit' };
  }
  return { error: didCommit && !code ? 'unconfirmed' : 'failed' };
}

async function validateAccount(accountId: string) {
  const binding = getResearchAccountBinding();
  if (binding.state !== 'ready') return undefined;
  const [user] = await invokeRequest(new GramJs.users.GetUsers({
    id: [new GramJs.InputUserSelf()],
  }), { shouldThrow: true }) || [];
  if (!(user instanceof GramJs.User) || user.id.toString() !== accountId
    || binding.accountEpoch !== getResearchAccountBinding().accountEpoch) return undefined;
  return binding.accountEpoch;
}

async function hasEbmlHeader(file: File) {
  if (typeof file.slice === 'function') {
    const buffer = await file.slice(0, EBML_HEADER.length).arrayBuffer();
    const bytes = new Uint8Array(buffer);
    return bytes.length === EBML_HEADER.length && EBML_HEADER.every((byte, index) => bytes[index] === byte);
  }
  const buffer = await file.arrayBuffer();
  const bytes = new Uint8Array(buffer);
  return bytes.length >= EBML_HEADER.length && EBML_HEADER.every((byte, index) => bytes[index] === byte);
}

export async function stageStickerStudioDraft({
  accountId, file, emoji, target, duration, width, height,
}: {
  accountId: string;
  file: File;
  emoji: string;
  target: StickerStudioTarget;
  duration?: number;
  width?: number;
  height?: number;
}): Promise<{ ticket: string } | { error: StickerStudioError }> {
  const kind: StickerStudioKind = target.kind ?? 'sticker';
  const isVideo = file.type === 'video/webm';
  if (!isVideo && !['image/webp', 'image/png'].includes(file.type)) {
    return { error: 'invalidImage' };
  }
  if (!file.size || file.size > (isVideo ? WEBM_MAX_BYTES[kind] : STATIC_MAX_BYTES)) {
    return { error: isVideo ? 'invalidVideo' : 'invalidImage' };
  }
  if (isVideo) {
    if (!await hasEbmlHeader(file)) return { error: 'invalidVideo' };
    if (typeof duration !== 'number' || !Number.isFinite(duration) || duration <= 0 || duration > MAX_VIDEO_DURATION) {
      return { error: 'invalidVideo' };
    }
  }
  if (!parseEmojiOnlyString(emoji) || emoji.includes('\n') || emoji.length > 48) return { error: 'invalidEmoji' };
  if (!NAME_PATTERN.test(target.shortName)) return { error: 'invalidName' };
  if (target.type === 'create' && (!target.title || Array.from(target.title).length > 64)) {
    return { error: 'invalidTitle' };
  }
  if (active.has(accountId)) return { error: 'busy' };
  active.add(accountId);
  staged.delete(accountId);
  try {
    const binding = await validateAccount(accountId);
    const isCurrent = () => Boolean(binding && getResearchAccountBinding().accountEpoch === binding);
    if (!binding) return { error: 'stale' };

    let existingSet: GramJs.InputStickerSetID | undefined;
    if (target.type === 'add') {
      const result = await invokeRequest(new GramJs.messages.GetStickerSet({
        stickerset: new GramJs.InputStickerSetShortName({ shortName: target.shortName }),
        hash: 0,
      }), { shouldThrow: true });
      if (!(result instanceof GramJs.messages.StickerSet) || !result.set.creator
        || result.set.masks || Boolean(result.set.emojis) !== (kind === 'emoji')) return { error: 'notOwned' };
      existingSet = new GramJs.InputStickerSetID({ id: result.set.id, accessHash: result.set.accessHash });
    } else {
      const available = await invokeRequest(new GramJs.stickers.CheckShortName({
        shortName: target.shortName,
      }), { shouldThrow: true });
      if (!available) return { error: 'occupied' };
    }

    if (!isCurrent()) return { error: 'stale' };
    const uploaded = await uploadFile(file);
    if (!isCurrent()) return { error: 'stale' };
    const targetSize = SIZE_BY_KIND[kind];
    const w = typeof width === 'number' && width > 0 ? width : targetSize;
    const h = typeof height === 'number' && height > 0 ? height : targetSize;
    const attributes = isVideo
      ? (kind === 'sticker'
        ? [
          new GramJs.DocumentAttributeVideo({ w, h, duration: duration!, nosound: true, videoCodec: 'vp9' }),
          new GramJs.DocumentAttributeSticker({ alt: emoji, stickerset: new GramJs.InputStickerSetEmpty() }),
          new GramJs.DocumentAttributeImageSize({ w, h }),
        ]
        : [new GramJs.DocumentAttributeFilename({ fileName: 'sticker.webm' })])
      : [
        new GramJs.DocumentAttributeImageSize({ w: targetSize, h: targetSize }),
        kind === 'emoji'
          ? new GramJs.DocumentAttributeCustomEmoji({ alt: emoji, stickerset: new GramJs.InputStickerSetEmpty() })
          : new GramJs.DocumentAttributeSticker({ alt: emoji, stickerset: new GramJs.InputStickerSetEmpty() }),
      ];

    const media = await invokeRequest(new GramJs.messages.UploadMedia({
      peer: new GramJs.InputPeerSelf(),
      media: new GramJs.InputMediaUploadedDocument({
        file: uploaded,
        mimeType: file.type,
        nosoundVideo: isVideo && kind === 'sticker' ? true : undefined,
        attributes,
      }),
    }), { shouldThrow: true });
    if (!isCurrent()) return { error: 'stale' };
    if (!(media instanceof GramJs.MessageMediaDocument) || !(media.document instanceof GramJs.Document)) {
      return { error: isVideo ? 'invalidVideo' : 'invalidImage' };
    }

    const { id, accessHash, fileReference } = media.document;
    const sticker = new GramJs.InputStickerSetItem({
      document: new GramJs.InputDocument({ id, accessHash, fileReference }), emoji,
    });
    const request = target.type === 'create' ? new GramJs.stickers.CreateStickerSet({
      userId: new GramJs.InputUserSelf(),
      title: target.title,
      shortName: target.shortName,
      stickers: [sticker],
      emojis: kind === 'emoji' ? true : undefined,
    }) : existingSet && new GramJs.stickers.AddStickerToSet({ stickerset: existingSet, sticker });
    if (!request) return { error: 'notOwned' };
    const ticket = crypto.randomUUID();
    staged.set(accountId, { binding, ticket, kind, request, expires: Date.now() + EXPIRY });
    return { ticket };
  } catch (error) {
    return errorResult(error);
  } finally {
    active.delete(accountId);
  }
}

export async function commitStickerStudioDraft({
  accountId, ticket,
}: {
  accountId: string;
  ticket: string;
}): Promise<{ shortName: string; kind: StickerStudioKind } | { error: StickerStudioError }> {
  const draft = staged.get(accountId);
  if (active.has(accountId)) return { error: 'busy' };
  if (!draft || draft.ticket !== ticket) return { error: 'stale' };
  staged.delete(accountId);
  if (draft.expires < Date.now() || draft.binding !== getResearchAccountBinding().accountEpoch) {
    return { error: 'stale' };
  }
  active.add(accountId);
  try {
    const result = await invokeRequest(draft.request, { shouldThrow: true, shouldRetryOnTimeout: false });
    if (!(result instanceof GramJs.messages.StickerSet)) return { error: 'unconfirmed' };
    return { shortName: result.set.shortName, kind: result.set.emojis ? 'emoji' : 'sticker' };
  } catch (error) {
    return errorResult(error, true);
  } finally {
    active.delete(accountId);
  }
}

export async function manageStickerStudioSet({
  accountId, action,
}: {
  accountId: string;
  action: StickerStudioManageAction;
}): Promise<{ shortName: string; kind: StickerStudioKind } | { error: StickerStudioError }> {
  if (!NAME_PATTERN.test(action.shortName)) return { error: 'invalidName' };
  if (action.type === 'rename' && (!action.title || Array.from(action.title).length > 64)) {
    return { error: 'invalidTitle' };
  }
  if (active.has(accountId)) return { error: 'busy' };
  active.add(accountId);
  try {
    const binding = await validateAccount(accountId);
    if (!binding) return { error: 'stale' };
    const result = await invokeRequest(new GramJs.messages.GetStickerSet({
      stickerset: new GramJs.InputStickerSetShortName({ shortName: action.shortName }),
      hash: 0,
    }), { shouldThrow: true });
    if (!(result instanceof GramJs.messages.StickerSet) || !result.set.creator || result.set.masks) {
      return { error: 'notOwned' };
    }
    const kind: StickerStudioKind = result.set.emojis ? 'emoji' : 'sticker';
    const stickerset = new GramJs.InputStickerSetID({ id: result.set.id, accessHash: result.set.accessHash });
    if (action.type === 'rename') {
      const updated = await invokeRequest(new GramJs.stickers.RenameStickerSet({
        stickerset, title: action.title,
      }), { shouldThrow: true, shouldRetryOnTimeout: false });
      if (!(updated instanceof GramJs.messages.StickerSet)) return { error: 'unconfirmed' };
      return { shortName: updated.set.shortName, kind };
    }
    const deleted = await invokeRequest(new GramJs.stickers.DeleteStickerSet({
      stickerset,
    }), { shouldThrow: true, shouldRetryOnTimeout: false });
    if (deleted !== true) return { error: 'unconfirmed' };
    return { shortName: result.set.shortName, kind };
  } catch (error) {
    return errorResult(error, true);
  } finally {
    active.delete(accountId);
  }
}
