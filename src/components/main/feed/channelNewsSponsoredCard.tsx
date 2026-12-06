import type { ElementRef } from '../../../lib/teact/teact';
import {
  memo, useEffect, useRef, useState,
} from '../../../lib/teact/teact';
import { getActions } from '../../../global';

import type { ChannelNewsAdPlacement } from './channelNewsSponsored';

import { getPhotoMediaHash, getVideoPreviewMediaHash } from '../../../global/helpers/messageMedia';
import { callApi } from '../../../api/gramjs/worker/connector';
import { canUseChannelNewsPanel, isChannelNewsAdFullyVisible } from './channelNewsSponsored';

import useLang from '../../../hooks/useLang';
import useLastCallback from '../../../hooks/useLastCallback';
import useMediaWithLoadProgress from '../../../hooks/useMediaWithLoadProgress';
import useOldLang from '../../../hooks/useOldLang';

import SafeLink from '../../common/SafeLink';
import Button from '../../ui/Button';
import Modal from '../../ui/Modal';

import styles from './channelNewsSponsoredCard.module.scss';

type Props = {
  accountId: string;
  placement: ChannelNewsAdPlacement;
  active: boolean;
  panelRef: ElementRef<HTMLDivElement>;
  onRemove: (randomId: string) => void;
};

type ReportStep = { title: string; options: { option: string; text: string }[] };

const viewedByAccount = new Map<string, Set<string>>();

function isUncovered(element: HTMLElement, rect: DOMRect) {
  const { left, top, width, height } = rect;
  return [[0.5, 0.5], [0.1, 0.1], [0.1, 0.9], [0.9, 0.1], [0.9, 0.9]].every(([x, y]) => {
    const topElement = document.elementFromPoint(left + width * x, top + height * y);
    return element.contains(topElement);
  });
}

export const ChannelNewsSponsoredCard = memo(({
  accountId, placement, active, panelRef, onRemove,
}: Props) => {
  const { message } = placement;
  const {
    randomId, title, buttonText, sponsorInfo, additionalInfo, url, canReport, content, photo,
  } = message;
  const { clickSponsored, viewSponsored, openUrl, showNotification, openPremiumModal } = getActions();
  const lang = useLang();
  const oldLang = useOldLang();
  const cardRef = useRef<HTMLElement>();
  const [inView, setInView] = useState(false);
  const [dialogOpen, setDialogOpen] = useState(false);
  const [steps, setSteps] = useState<ReportStep[]>([]);
  const [isReporting, setIsReporting] = useState(false);
  const [retryOption, setRetryOption] = useState<string>();
  const reportGenerationRef = useRef({ value: 0 });
  const hash = content.photo ? getPhotoMediaHash(content.photo, 'pictogram')
    : content.video ? getVideoPreviewMediaHash(content.video) : undefined;
  const { mediaData: preview } = useMediaWithLoadProgress(hash, !active || !inView);
  const { mediaData: avatar } = useMediaWithLoadProgress(
    photo && getPhotoMediaHash(photo, 'pictogram'), !active || !inView,
  );

  const canInteract = useLastCallback(() => active && canUseChannelNewsPanel(panelRef.current));
  const handleClose = useLastCallback(() => {
    reportGenerationRef.current.value++;
    setDialogOpen(false);
    setSteps([]);
    setIsReporting(false);
    setRetryOption(undefined);
  });

  useEffect(() => {
    const generation = reportGenerationRef.current;
    if (!active) handleClose();
    return () => {
      generation.value++;
    };
  }, [accountId, active, randomId, handleClose]);

  useEffect(() => {
    const root = panelRef.current;
    const target = cardRef.current;
    if (!active || !root || !target || typeof IntersectionObserver === 'undefined') return undefined;
    const viewed = viewedByAccount.get(accountId) || new Set<string>();
    viewedByAccount.set(accountId, viewed);

    const check = () => {
      if (viewed.has(randomId) || !canUseChannelNewsPanel(root) || !document.hasFocus()
        || document.body.classList.contains('has-open-dialog')) return;
      const bounds = root.getBoundingClientRect();
      const rect = target.getBoundingClientRect();
      const clip = {
        left: Math.max(0, bounds.left), top: Math.max(0, bounds.top),
        right: Math.min(window.innerWidth, bounds.right), bottom: Math.min(window.innerHeight, bounds.bottom),
      };
      if (!isChannelNewsAdFullyVisible(rect, clip) || !isUncovered(target, rect)) return;
      viewed.add(randomId);
      viewSponsored({ randomId });
    };
    const observer = new IntersectionObserver(([entry]) => {
      setInView(entry.isIntersecting);
      if (entry.intersectionRatio >= 1) check();
    }, { root, threshold: [0, 1] });
    const overlayObserver = new MutationObserver(check);
    overlayObserver.observe(document.body, { attributes: true, attributeFilter: ['class'] });
    observer.observe(target);
    root.addEventListener('scroll', check, { passive: true });
    window.addEventListener('focus', check);
    document.addEventListener('visibilitychange', check);
    return () => {
      observer.disconnect();
      overlayObserver.disconnect();
      root.removeEventListener('scroll', check);
      window.removeEventListener('focus', check);
      document.removeEventListener('visibilitychange', check);
    };
  }, [accountId, active, panelRef, randomId, viewSponsored]);

  const openDestination = useLastCallback(() => {
    if (!canInteract()) return;
    clickSponsored({ randomId });
    openUrl({ url });
  });

  const report = useLastCallback(async (option: string) => {
    if (!canReport || !canInteract() || isReporting) return;
    const generation = ++reportGenerationRef.current.value;
    setRetryOption(undefined);
    setIsReporting(true);
    const result = await callApi('reportSponsoredMessage', { randomId, option }).catch(() => undefined);
    const isRemoved = result?.type === 'hidden' || result?.type === 'reported';
    if (isRemoved) onRemove(randomId);
    if (generation !== reportGenerationRef.current.value) return;
    setIsReporting(false);
    if (!result) {
      setRetryOption(option);
    } else if (result.type === 'selectOption') {
      setSteps((previous) => [...previous, { title: result.title, options: result.options }]);
    } else if (result.type === 'premiumRequired') {
      handleClose();
      openPremiumModal({ initialSection: 'no_ads' });
    } else if (isRemoved) {
      handleClose();
      showNotification({ message: oldLang(result.type === 'hidden' ? 'AdHidden' : 'AdReported') });
    } else {
      setRetryOption(option);
    }
  });

  const step = steps[steps.length - 1];
  const text = content.text?.text;
  return (
    <article className={styles.ad} ref={cardRef} data-news-sponsored-id={randomId}>
      <div className={styles.byline}>
        {avatar && <img className={styles.avatar} src={avatar} alt="" />}
        <strong className={styles.title} dir="auto">{title}</strong>
        <Button color="translucent" size="tiny" onClick={() => setDialogOpen(true)}>
          {lang('SponsoredMessageAd')}
        </Button>
      </div>
      {preview && <img className={styles.media} src={preview} alt="" />}
      {text && <p className={styles.summary} dir="auto">{text}</p>}
      <Button color="translucent" size="tiny" onClick={openDestination}>{buttonText || title}</Button>
      {dialogOpen && (
        <Modal
          isOpen
          hasCloseButton
          title={step ? oldLang('ReportAd') : lang('SponsoredMessageAd')}
          onClose={handleClose}
        >
          {step ? (
            <>
              <p>{step.title}</p>
              {step.options.map(({ option, text: label }) => (
                <Button key={option} disabled={isReporting} onClick={() => void report(option)}>{label}</Button>
              ))}
              <Button disabled={isReporting} onClick={() => setSteps((previous) => previous.slice(0, -1))}>
                {oldLang('Back')}
              </Button>
            </>
          ) : (
            <>
              {sponsorInfo && <p dir="auto">{sponsorInfo}</p>}
              {additionalInfo && <p dir="auto">{additionalInfo}</p>}
              <SafeLink text={oldLang('SponsoredMessageInfo')} url={lang('SponsoredMessageAlertLearnMoreUrl')} />
              {canReport && (
                <Button disabled={isReporting} onClick={() => void report('')}>{oldLang('ReportAd')}</Button>
              )}
            </>
          )}
          {retryOption !== undefined && (
            <Button onClick={() => void report(retryOption)}>{oldLang('Retry')}</Button>
          )}
        </Modal>
      )}
    </article>
  );
});
