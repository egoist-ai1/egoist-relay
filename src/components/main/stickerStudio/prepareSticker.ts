import { blobToFile } from '../../../util/files';

export type StickerPackKind = 'sticker' | 'emoji';
export type StickerImageError = 'invalidImage' | 'invalidVideo' | 'tooLarge' | 'cannotEncode';
export type PreparedSticker = { file: File; duration?: number; width: number; height: number };

const SIZE_BY_KIND: Record<StickerPackKind, number> = { sticker: 512, emoji: 100 };
const INSET_BY_KIND: Record<StickerPackKind, number> = { sticker: 8, emoji: 2 };
const WEBM_MAX_BYTES: Record<StickerPackKind, number> = { sticker: 256_000, emoji: 65_536 };
const EBML_HEADER = [0x1a, 0x45, 0xdf, 0xa3];
const MAX_VIDEO_DURATION_SECONDS = 3;
const MAX_INPUT_BYTES = 25 * 1024 * 1024;
const MAX_INPUT_PIXELS = 36_000_000;
const MAX_OUTPUT_BYTES = 512 * 1024;
const ALLOWED_IMAGE_TYPES = ['image/jpeg', 'image/png', 'image/webp'];
const WEBP_QUALITIES = [0.92, 0.76, 0.58, 0.4];

function encode(canvas: HTMLCanvasElement, type: string, quality?: number) {
  return new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, type, quality));
}

function isWebmFile(file: File) {
  return file.type === 'video/webm' || (!file.type && /\.webm$/i.test(file.name));
}

function probeVideo(file: File): Promise<{ width: number; height: number; duration: number } | undefined> {
  return new Promise((resolve) => {
    const video = document.createElement('video');
    const url = URL.createObjectURL(file);
    let settled = false;
    const finish = (value?: { width: number; height: number; duration: number }) => {
      if (settled) return;
      settled = true;
      URL.revokeObjectURL(url);
      video.removeAttribute('src');
      video.load();
      resolve(value);
    };
    const timer = window.setTimeout(() => finish(undefined), 4000);
    video.preload = 'metadata';
    video.muted = true;
    video.playsInline = true;
    video.onloadedmetadata = () => {
      window.clearTimeout(timer);
      finish({ width: video.videoWidth, height: video.videoHeight, duration: video.duration });
    };
    video.onerror = () => {
      window.clearTimeout(timer);
      finish(undefined);
    };
    video.src = url;
  });
}

async function prepareWebmSticker(
  file: File,
  kind: StickerPackKind,
): Promise<PreparedSticker | { error: StickerImageError }> {
  if (!file.size || file.size > WEBM_MAX_BYTES[kind]) return { error: 'tooLarge' };
  const header = new Uint8Array(await file.slice(0, EBML_HEADER.length).arrayBuffer());
  if (header.length < EBML_HEADER.length || EBML_HEADER.some((byte, index) => header[index] !== byte)) {
    return { error: 'invalidVideo' };
  }
  const meta = await probeVideo(file);
  if (!meta || !Number.isFinite(meta.duration) || meta.duration <= 0 || meta.duration > MAX_VIDEO_DURATION_SECONDS) {
    return { error: 'invalidVideo' };
  }
  const targetSize = SIZE_BY_KIND[kind];
  const validDimensions = kind === 'emoji'
    ? meta.width === targetSize && meta.height === targetSize
    : meta.width > 0 && meta.height > 0 && Math.max(meta.width, meta.height) === targetSize;
  if (!validDimensions) return { error: 'invalidVideo' };
  return {
    file: blobToFile(new Blob([file], { type: 'video/webm' }), 'sticker.webm'),
    duration: meta.duration,
    width: meta.width,
    height: meta.height,
  };
}

export async function prepareSticker(
  file: File,
  kind: StickerPackKind = 'sticker',
): Promise<PreparedSticker | { error: StickerImageError }> {
  if (!file.size) return { error: 'invalidImage' };
  if (isWebmFile(file)) {
    return prepareWebmSticker(file, kind);
  }
  if (file.type && !ALLOWED_IMAGE_TYPES.includes(file.type)) return { error: 'invalidImage' };
  if (file.size > MAX_INPUT_BYTES) return { error: 'tooLarge' };

  let image: ImageBitmap;
  try {
    image = await createImageBitmap(file);
  } catch {
    return { error: 'invalidImage' };
  }

  try {
    if (image.width * image.height > MAX_INPUT_PIXELS) return { error: 'tooLarge' };
    const size = SIZE_BY_KIND[kind];
    const inset = INSET_BY_KIND[kind];
    const canvas = document.createElement('canvas');
    canvas.width = size;
    canvas.height = size;
    const context = canvas.getContext('2d');
    if (!context) return { error: 'cannotEncode' };

    const scale = (size - 2 * inset) / Math.max(image.width, image.height);
    const width = Math.max(1, Math.round(image.width * scale));
    const height = Math.max(1, Math.round(image.height * scale));
    context.imageSmoothingQuality = 'high';
    context.drawImage(image, Math.floor((size - width) / 2), Math.floor((size - height) / 2), width, height);

    for (const quality of WEBP_QUALITIES) {
      const blob = await encode(canvas, 'image/webp', quality);
      if (blob?.type !== 'image/webp') break;
      if (blob.size <= MAX_OUTPUT_BYTES) {
        return { file: blobToFile(blob, 'sticker.webp'), width: size, height: size };
      }
    }
    const blob = await encode(canvas, 'image/png');
    if (blob?.type === 'image/png' && blob.size <= MAX_OUTPUT_BYTES) {
      return { file: blobToFile(blob, 'sticker.png'), width: size, height: size };
    }
    return { error: 'cannotEncode' };
  } catch {
    return { error: 'cannotEncode' };
  } finally {
    image.close();
  }
}
