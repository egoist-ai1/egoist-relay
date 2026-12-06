import {
  memo, useCallback, useEffect, useState,
} from '../../lib/teact/teact';
import { getActions } from '../../global';

import { formatFileSize } from '../../util/textFormat';

import useLang from '../../hooks/useLang';

import Button from '../ui/Button';
import InputText from '../ui/InputText';
import Modal from '../ui/Modal';

import styles from './StoryPublisherModal.module.scss';

interface OwnProps {
  isOpen: boolean;
  file?: File;
  onClose: () => void;
}

type StoryPrivacy = 'all' | 'contacts' | 'closeFriends';

const STORY_PERIODS = [21600, 43200, 86400, 172800] as const;

function StoryPublisherModal({
  isOpen,
  file,
  onClose,
}: OwnProps) {
  const { postStory } = getActions();
  const lang = useLang();

  const [previewUrl, setPreviewUrl] = useState<string | undefined>();
  const [caption, setCaption] = useState<string>('');
  const [isPinned, setIsPinned] = useState<boolean>(false);
  const [noForwards, setNoForwards] = useState<boolean>(false);
  const [privacy, setPrivacy] = useState<StoryPrivacy>('all');
  const [period, setPeriod] = useState<number>(86400);
  const [videoMeta, setVideoMeta] = useState<{ duration: number; width: number; height: number }>();
  const [isPublishing, setIsPublishing] = useState<boolean>(false);

  const isVideo = Boolean(file && (file.type.startsWith('video/') || file.name.endsWith('.mp4')));

  useEffect(() => {
    if (file) {
      const url = URL.createObjectURL(file);
      setPreviewUrl(url);
      setVideoMeta(undefined);
      return () => {
        URL.revokeObjectURL(url);
      };
    } else {
      setPreviewUrl(undefined);
      setCaption('');
      setIsPinned(false);
      setNoForwards(false);
      setPrivacy('all');
      setPeriod(86400);
      setVideoMeta(undefined);
      setIsPublishing(false);
    }
    return undefined;
  }, [file]);

  const handleCaptionChange = useCallback((e: React.ChangeEvent<HTMLInputElement>) => {
    setCaption(e.currentTarget.value);
  }, []);

  const handleVideoMetadata = useCallback((e: React.SyntheticEvent<HTMLVideoElement>) => {
    const el = e.currentTarget;
    if (el.videoWidth && el.videoHeight) {
      setVideoMeta({
        duration: Number.isFinite(el.duration) ? el.duration : 0,
        width: el.videoWidth,
        height: el.videoHeight,
      });
    }
  }, []);

  const handlePublish = useCallback(() => {
    if (!file || isPublishing) return;
    setIsPublishing(true);
    try {
      postStory({
        file,
        caption: caption.trim() || undefined,
        pinned: isPinned,
        period,
        privacy,
        noForwards,
        duration: videoMeta?.duration,
        width: videoMeta?.width,
        height: videoMeta?.height,
      });
      onClose();
    } finally {
      setIsPublishing(false);
    }
  }, [file, isPublishing, postStory, caption, isPinned, period, privacy, noForwards, videoMeta, onClose]);

  if (!file || !previewUrl) {
    return undefined;
  }

  return (
    <Modal
      isOpen={isOpen}
      onClose={onClose}
      hasCloseButton
      className={styles.root}
      title={lang('RelayStoryTitle')}
    >
      <div className={styles.content}>
        <div className={styles.previewContainer}>
          {isVideo ? (
            <video
              src={previewUrl}
              className={styles.mediaPreview}
              autoPlay
              controls
              loop
              playsInline
              onLoadedMetadata={handleVideoMetadata}
            />
          ) : (
            <img
              src={previewUrl}
              alt="Story preview"
              className={styles.mediaPreview}
            />
          )}
        </div>

        <div className={styles.fileMeta}>
          <span>{file.name}</span>
          <span>{formatFileSize(lang, file.size)}</span>
        </div>

        <div className={styles.captionWrapper}>
          <InputText
            value={caption}
            placeholder={lang('RelayStoryCaptionPlaceholder')}
            onChange={handleCaptionChange}
            disabled={isPublishing}
          />
        </div>

        <label className={styles.selectRow}>
          <span>{lang('RelayStoryPrivacy')}</span>
          <select
            className={styles.select}
            value={privacy}
            disabled={isPublishing}
            onChange={(e) => setPrivacy(e.currentTarget.value as StoryPrivacy)}
          >
            <option value="all">{lang('RelayStoryPrivacyAll')}</option>
            <option value="contacts">{lang('RelayStoryPrivacyContacts')}</option>
            <option value="closeFriends">{lang('RelayStoryPrivacyCloseFriends')}</option>
          </select>
        </label>

        <label className={styles.selectRow}>
          <span>{lang('RelayStoryDuration')}</span>
          <select
            className={styles.select}
            value={period}
            disabled={isPublishing}
            onChange={(e) => setPeriod(Number(e.currentTarget.value))}
          >
            {STORY_PERIODS.map((seconds) => (
              <option key={seconds} value={seconds}>
                {lang('RelayStoryHours', { hours: Math.round(seconds / 3600) })}
              </option>
            ))}
          </select>
        </label>

        <label className={styles.optionsRow}>
          <span>{lang('RelayStoryPinToProfile')}</span>
          <input
            type="checkbox"
            checked={isPinned}
            onChange={() => setIsPinned((prev) => !prev)}
            disabled={isPublishing}
          />
        </label>

        <label className={styles.optionsRow}>
          <span>{lang('RelayStoryNoForwards')}</span>
          <input
            type="checkbox"
            checked={noForwards}
            onChange={() => setNoForwards((prev) => !prev)}
            disabled={isPublishing}
          />
        </label>

        <div className={styles.actions}>
          <Button
            color="translucent"
            onClick={onClose}
            disabled={isPublishing}
          >
            {lang('Cancel')}
          </Button>
          <Button
            onClick={handlePublish}
            disabled={isPublishing}
            isLoading={isPublishing}
          >
            {lang(isPublishing ? 'RelayStoryPublishing' : 'RelayStoryPublish')}
          </Button>
        </div>
      </div>
    </Modal>
  );
}

export default memo(StoryPublisherModal);
