import { useReducer, useState } from 'react';
import type { ReactNode } from 'react';
import { useLocation, useNavigate } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { Segmented, Switch } from '@kovan/ds/components/Choice';
import { DemoBar, DemoControlGroup } from '@kovan/ds/components/DemoBar';
import { Select } from '@kovan/ds/components/Field';
import { Drawer } from '@kovan/ds/components/Overlay';
import { Icon } from '@kovan/ds/icons';
import { cx } from '@kovan/ds/lib/cx';
import { mockControl } from '../../api/mock/control';
import type { Fault } from '../../api/mock/control';
import { startDemo, stopDemo, usePlay } from '../../demo/play';
import { useT, useText } from '../../i18n';
import { shellText } from '../../i18n/shell';
import { useSettings } from '../../state/settings';
import type { Skin } from '../../state/settings';
import { PlayStrip } from './PlayStrip';
import { StatePicker } from './StatePicker';

function Controls({ stacked }: { stacked?: boolean }) {
  const { t } = useT();
  const x = useText(shellText);
  const settings = useSettings();
  const navigate = useNavigate();
  const location = useLocation();
  const [, refresh] = useReducer((n: number) => n + 1, 0);
  const fault = mockControl.fault;

  const setFault = (value: Fault) => {
    mockControl.fault = value;
    refresh();
    navigate(location.pathname + location.search, { replace: true, state: { reload: Date.now() } });
  };

  const wrap = (label: string, node: ReactNode) => (stacked ? <DemoControlGroup label={label}>{node}</DemoControlGroup> : node);

  return (
    <div className={cx(stacked ? 'flex flex-col items-start gap-5' : 'contents')}>
      {wrap(
        t.demo.skin,
        <Segmented
          size="sm"
          label={t.demo.skin}
          value={settings.skin}
          onChange={(skin: Skin) => settings.set({ skin })}
          options={[
            { value: 'forge', label: 'Forge' },
            { value: 'paper', label: 'Paper' },
            { value: 'pop', label: 'Pop' },
          ]}
        />,
      )}
      {wrap(
        t.demo.mode,
        <Segmented
          size="sm"
          label={t.demo.mode}
          value={settings.mode}
          onChange={(mode) => settings.set({ mode })}
          options={[
            {
              value: 'dark',
              label: (
                <span className="flex items-center gap-1">
                  <Icon name="moon" size="sm" aria-hidden="true" />
                  {t.demo.dark}
                </span>
              ),
            },
            {
              value: 'light',
              label: (
                <span className="flex items-center gap-1">
                  <Icon name="sun" size="sm" aria-hidden="true" />
                  {t.demo.light}
                </span>
              ),
            },
          ]}
        />,
      )}
      {wrap(
        t.demo.view,
        <Segmented
          size="sm"
          label={t.demo.view}
          value={settings.view}
          onChange={(view) => settings.set({ view })}
          options={[
            { value: 'b2c', label: t.demo.b2c },
            { value: 'b2b', label: t.demo.b2b },
          ]}
        />,
      )}
      {wrap(
        t.demo.lang,
        <Segmented
          size="sm"
          label={t.demo.lang}
          value={settings.lang}
          onChange={(lang) => settings.set({ lang })}
          options={[
            { value: 'pl', label: 'PL' },
            { value: 'en', label: 'EN' },
          ]}
        />,
      )}
      <Select
        hideLabel={!stacked}
        label={x.network}
        value={fault}
        onChange={(event) => setFault(event.target.value as Fault)}
        className={stacked ? 'w-full' : undefined}
        options={[
          { value: 'none', label: x.netNormal },
          { value: 'slow', label: x.netSlow },
          { value: 'empty', label: x.netEmpty },
          { value: 'unavailable', label: x.netDown },
        ]}
      />
      <Switch
        label={t.demo.hood}
        checked={settings.hood}
        onChange={(event) => settings.set({ hood: event.target.checked })}
        className={stacked ? 'w-full gap-3' : 'gap-3'}
      />
    </div>
  );
}

function PlayButton() {
  const x = useText(shellText);
  const navigate = useNavigate();
  const running = usePlay((s) => s.running);
  if (running) {
    return (
      <Button size="sm" variant="secondary" aria-label={x.stopDemo} onClick={() => stopDemo()} iconStart={<Icon name="stop" size="sm" aria-hidden="true" />} className="h-11 lg:h-9">
        {x.stop}
      </Button>
    );
  }
  return (
    <Button
      size="sm"
      onClick={() => startDemo((to: string) => navigate(to, { state: { reload: Date.now() } }))}
      iconStart={<Icon name="play" size="sm" aria-hidden="true" />}
      className="h-11 lg:h-9"
    >
      {x.play}
    </Button>
  );
}

export function DemoBarContainer() {
  const { t } = useT();
  const x = useText(shellText);
  const [open, setOpen] = useState(false);
  return (
    <>
      <DemoBar
        label={t.demo.bar}
        primary={
          <>
            <PlayButton />
            <StatePicker />
          </>
        }
        secondary={<Controls />}
        note={t.demo.note}
        compact={
          <Button
            size="sm"
            variant="ghost"
            aria-haspopup="dialog"
            aria-expanded={open}
            onClick={() => setOpen(true)}
            iconStart={<Icon name="sliders" size="sm" aria-hidden="true" />}
            className="h-11"
          >
            <span className="sr-only sm:not-sr-only">{x.controls}</span>
          </Button>
        }
        strip={<PlayStrip />}
      />
      <Drawer open={open} onClose={() => setOpen(false)} side="bottom" title={x.controlsTitle} closeLabel={x.close}>
        <Controls stacked />
        <p className="mt-5 type-caption text-muted">{t.demo.note}</p>
      </Drawer>
    </>
  );
}
