import { DemoStrip } from '@kovan/ds/components/DemoBar';
import { Progress } from '@kovan/ds/components/Feedback';
import { usePlay } from '../../demo/play';
import { useT, useText } from '../../i18n';
import { shellText } from '../../i18n/shell';

export function PlayStrip() {
  const { lang } = useT();
  const x = useText(shellText);
  const { running, caption, step, total } = usePlay();
  const show = running && caption;
  return (
    <div aria-live="polite" aria-atomic="true">
      {show ? (
        <DemoStrip
          caption={
            <>
              <span className="sr-only">{x.playing}: </span>
              {caption[lang]}
            </>
          }
          meta={total > 0 ? x.step(Math.min(step, total), total) : undefined}
          progress={total > 0 ? <Progress value={step} max={total} label={x.progress} /> : undefined}
        />
      ) : null}
    </div>
  );
}
