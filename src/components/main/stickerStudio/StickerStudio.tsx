import {
  memo, useEffect, useRef, useState,
} from '../../../lib/teact/teact';
import { getActions, getGlobal } from '../../../global';

import type {
  StickerStudioError, StickerStudioKind, StickerStudioTarget,
} from '../../../api/gramjs/methods/stickerStudio';
import type { StickerImageError } from './prepareSticker';

import { selectIsCurrentUserFrozen } from '../../../global/selectors';
import { callApi } from '../../../api/gramjs/worker/connector';
import { prepareSticker } from './prepareSticker';
import { getStickerStudioStrings } from './stickerStudioStrings';

import useSelector from '../../../hooks/data/useSelector';
import useLang from '../../../hooks/useLang';
import useLastCallback from '../../../hooks/useLastCallback';

import Button from '../../ui/Button';
import Modal from '../../ui/Modal';

import styles from './StickerStudio.module.scss';

export const STICKER_STUDIO_EVENT = 'relay:open-sticker-studio';

type OwnProps = { accountId: string };
type Notice = StickerImageError | StickerStudioError | 'created' | 'added' | 'renamed' | 'deleted';
type StudioMode = 'create' | 'add' | 'rename' | 'delete';
type DraftImage = { file: File; url: string; duration?: number; width: number; height: number };

function isStickerSession(accountId: string) {
  const global = getGlobal();
  const service = document.documentElement.dataset.relayActiveApp;
  return global.currentUserId === accountId && !global.passcode?.isScreenLocked
    && (!service || service === 'telegram');
}

function StickerStudio({ accountId }: OwnProps) {
  const strings = getStickerStudioStrings(useLang().code);
  const isLocked = useSelector((global) => global.passcode?.isScreenLocked);
  const [isOpen, setIsOpen] = useState(false);
  const [image, setImage] = useState<DraftImage>();
  const [kind, setKind] = useState<StickerStudioKind>('sticker');
  const [mode, setMode] = useState<StudioMode>('create');
  const [title, setTitle] = useState('');
  const [shortName, setShortName] = useState('');
  const [emoji, setEmoji] = useState('');
  const [notice, setNotice] = useState<Notice>();
  const [phase, setPhase] = useState<'working' | 'submitting'>();
  const [resultPack, setResultPack] = useState<{ shortName: string; kind: StickerStudioKind }>();
  const fileInputRef = useRef<HTMLInputElement>();
  const lifecycleRef = useRef({ revision: 0, busy: false, url: '' });
  const canEdit = !phase && !resultPack && notice !== 'deleted';

  const releaseImage = useLastCallback(() => {
    const operation = lifecycleRef.current;
    if (operation.url) URL.revokeObjectURL(operation.url);
    operation.url = '';
  });

  const close = useLastCallback(() => {
    lifecycleRef.current.revision++;
    lifecycleRef.current.busy = false;
    releaseImage();
    setPhase(undefined);
    setImage(undefined);
    setNotice(undefined);
    setResultPack(undefined);
    setKind('sticker');
    setMode('create');
    setTitle('');
    setShortName('');
    setEmoji('');
    setIsOpen(false);
  });

  useEffect(() => {
    const operation = lifecycleRef.current;
    const open = () => {
      if (isStickerSession(accountId)) setIsOpen(true);
    };
    const onServiceChange = () => {
      if (!isStickerSession(accountId)) close();
    };
    window.addEventListener(STICKER_STUDIO_EVENT, open);
    window.addEventListener('egoist-relay-service-change', onServiceChange);
    return () => {
      operation.revision++;
      releaseImage();
      window.removeEventListener(STICKER_STUDIO_EVENT, open);
      window.removeEventListener('egoist-relay-service-change', onServiceChange);
    };
  }, [accountId, close, lifecycleRef, releaseImage]);

  useEffect(() => {
    if (isLocked) close();
  }, [isLocked, close]);

  const isCurrent = useLastCallback((revision: number) => (
    lifecycleRef.current.revision === revision && isStickerSession(accountId)
  ));

  async function loadImage(file: File) {
    if (!canEdit || lifecycleRef.current.busy || !isStickerSession(accountId)) return;
    lifecycleRef.current.busy = true;
    const revision = ++lifecycleRef.current.revision;
    releaseImage();
    setNotice(undefined);
    setImage(undefined);
    setPhase('working');
    try {
      const prepared = await prepareSticker(file, kind);
      if (!isCurrent(revision)) return;
      if ('error' in prepared) {
        setNotice(prepared.error);
        return;
      }
      const url = URL.createObjectURL(prepared.file);
      lifecycleRef.current.url = url;
      setImage({
        file: prepared.file,
        url,
        duration: prepared.duration,
        width: prepared.width,
        height: prepared.height,
      });
    } catch {
      if (isCurrent(revision)) setNotice('cannotEncode');
    } finally {
      if (isCurrent(revision)) {
        lifecycleRef.current.busy = false;
        setPhase(undefined);
      }
    }
  }

  async function submit() {
    const isMediaMode = mode === 'create' || mode === 'add';
    if ((isMediaMode && !image) || !canEdit || lifecycleRef.current.busy || !isStickerSession(accountId)) return;
    if (selectIsCurrentUserFrozen(getGlobal())) {
      getActions().openFrozenAccountModal();
      return;
    }
    const name = shortName.trim();
    lifecycleRef.current.busy = true;
    const revision = ++lifecycleRef.current.revision;
    setNotice(undefined);
    setPhase('submitting');
    let requestedCommit = false;
    try {
      if (!isMediaMode) {
        requestedCommit = true;
        const action = mode === 'rename'
          ? { type: 'rename' as const, shortName: name, title: title.trim() }
          : { type: 'delete' as const, shortName: name };
        const result = await callApi('manageStickerStudioSet', { accountId, action });
        if (!isCurrent(revision)) return;
        if ('error' in result) {
          setNotice(result.error);
          if (result.error === 'unconfirmed') setResultPack({ shortName: name, kind });
          return;
        }
        setNotice(mode === 'rename' ? 'renamed' : 'deleted');
        if (mode === 'rename') setResultPack(result);
        return;
      }
      const target: StickerStudioTarget = mode === 'create'
        ? { type: 'create', title: title.trim(), shortName: name, kind }
        : { type: 'add', shortName: name, kind };
      const stage = await callApi('stageStickerStudioDraft', {
        accountId,
        file: image!.file,
        emoji: emoji.trim(),
        target,
        duration: image!.duration,
        width: image!.width,
        height: image!.height,
      });
      if (!isCurrent(revision)) return;
      if ('error' in stage) {
        setNotice(stage.error);
        return;
      }
      requestedCommit = true;
      const result = await callApi('commitStickerStudioDraft', { accountId, ticket: stage.ticket });
      if (!isCurrent(revision)) return;
      if ('error' in result) {
        setNotice(result.error);
        if (result.error === 'unconfirmed') setResultPack({ shortName: name, kind });
        return;
      }
      setNotice(mode === 'create' ? 'created' : 'added');
      setResultPack(result);
    } catch {
      if (isCurrent(revision)) {
        setNotice(requestedCommit ? 'unconfirmed' : 'failed');
        if (requestedCommit && mode !== 'delete') setResultPack({ shortName: name, kind });
      }
    } finally {
      if (isCurrent(revision)) {
        lifecycleRef.current.busy = false;
        setPhase(undefined);
      }
    }
  }

  const status = phase || notice;
  const isError = Boolean(!phase && notice && !['created', 'added', 'renamed', 'deleted'].includes(notice));
  const openTelegramLink = (url: string) => {
    if (!isStickerSession(accountId)) return;
    close();
    getActions().openTelegramLink({ url });
  };
  const isMediaMode = mode === 'create' || mode === 'add';

  return (
    <Modal
      isOpen={isOpen && !isLocked}
      title={strings.title}
      dialogClassName={styles.dialog}
      hasCloseButton
      noFreezeOnClose
      onClose={close}
    >
      {isOpen && !isLocked && (
        <div className={styles.editor} data-sticker-studio>
          <div className={styles.imageTools}>
            {image && (image.file.type === 'video/webm' ? (
              <video className={styles.preview} src={image.url} autoPlay loop muted playsInline />
            ) : (
              <img className={styles.preview} src={image.url} alt={strings.preview} />
            ))}
            <input
              ref={fileInputRef}
              type="file"
              accept="image/jpeg,image/png,image/webp,video/webm"
              hidden
              onChange={(event) => {
                const file = event.currentTarget.files?.[0];
                event.currentTarget.value = '';
                if (file) void loadImage(file);
              }}
            />
            {canEdit && isMediaMode && (
              <>
                <Button color="secondary" onClick={() => fileInputRef.current?.click()}>{strings.choose}</Button>
                <p className={styles.hint}>{strings.imageHint}</p>
              </>
            )}
            {image && (
              <a
                className="Button secondary"
                href={image.url}
                download={image.file.name}
                onClick={(event) => {
                  event.stopPropagation();
                  if (!isStickerSession(accountId)) event.preventDefault();
                }}
              >
                {strings.save}
              </a>
            )}
          </div>
          <form
            className={styles.form}
            onSubmit={(event) => {
              event.preventDefault();
              void submit();
            }}
          >
            <fieldset className={styles.fields} disabled={!canEdit}>
              <label htmlFor="relay-sticker-kind">{strings.kind}</label>
              <select
                id="relay-sticker-kind"
                className={styles.field}
                value={kind}
                onChange={(event) => {
                  const nextKind: StickerStudioKind = event.currentTarget.value === 'emoji' ? 'emoji' : 'sticker';
                  releaseImage();
                  setImage(undefined);
                  setNotice(undefined);
                  setKind(nextKind);
                }}
              >
                <option value="sticker">{strings.kindSticker}</option>
                <option value="emoji">{strings.kindEmoji}</option>
              </select>
              {isMediaMode && (
                <>
                  <label htmlFor="relay-sticker-emoji">{strings.emoji}</label>
                  <input
                    id="relay-sticker-emoji"
                    className={styles.field}
                    value={emoji}
                    maxLength={48}
                    autoComplete="off"
                    aria-describedby="relay-sticker-emoji-hint"
                    required
                    onInput={(event) => setEmoji(event.currentTarget.value)}
                  />
                  <p id="relay-sticker-emoji-hint" className={styles.hint}>{strings.emojiHint}</p>
                </>
              )}
              <label htmlFor="relay-sticker-mode">{strings.pack}</label>
              <select
                id="relay-sticker-mode"
                className={styles.field}
                value={mode}
                onChange={(event) => {
                  const val = event.currentTarget.value;
                  setMode(val === 'add' || val === 'rename' || val === 'delete' ? val : 'create');
                }}
              >
                <option value="create">{strings.create}</option>
                <option value="add">{strings.add}</option>
                <option value="rename">{strings.rename}</option>
                <option value="delete">{strings.delete}</option>
              </select>
              {(mode === 'create' || mode === 'rename') && (
                <>
                  <label htmlFor="relay-sticker-title">{strings.titleField}</label>
                  <input
                    id="relay-sticker-title"
                    className={styles.field}
                    value={title}
                    autoComplete="off"
                    maxLength={128}
                    required
                    onInput={(event) => setTitle(event.currentTarget.value)}
                  />
                </>
              )}
              <label htmlFor="relay-sticker-name">{strings.shortName}</label>
              <input
                id="relay-sticker-name"
                className={styles.field}
                value={shortName}
                dir="ltr"
                autoComplete="off"
                autoCapitalize="off"
                spellCheck={false}
                maxLength={64}
                aria-describedby="relay-sticker-name-hint"
                required
                onInput={(event) => setShortName(event.currentTarget.value)}
              />
              <p id="relay-sticker-name-hint" className={styles.hint}>{strings.shortNameHint}</p>
            </fieldset>
            {resultPack ? (
              <Button
                onClick={() => {
                  const base = resultPack.kind === 'emoji' ? 'addemoji' : 'addstickers';
                  openTelegramLink(`https://t.me/${base}/${encodeURIComponent(resultPack.shortName)}`);
                }}
              >
                {strings.openPack}
              </Button>
            ) : (
              <Button type="submit" isLoading={phase === 'submitting'} disabled={(isMediaMode && !image) || !canEdit}>
                {strings[mode]}
              </Button>
            )}
          </form>
          {status && <p className={styles.status} role={isError ? 'alert' : 'status'}>{strings[status]}</p>}
          <Button color="translucent" onClick={() => openTelegramLink('https://t.me/Stickers')}>
            {strings.openBot}
          </Button>
        </div>
      )}
    </Modal>
  );
}

export default memo(StickerStudio);
