import { useRef, useState } from 'react';
import { create } from 'zustand';
import { Lock } from 'lucide-react';
import { Panel, SettingsRow } from '@kovan/ds/components/Account';
import { Button } from '@kovan/ds/components/Button';
import { Switch } from '@kovan/ds/components/Choice';
import { Banner } from '@kovan/ds/components/Feedback';
import { useToast } from '@kovan/ds/components/Overlay';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { accountApi, useAccount } from '../../api/account';
import type { Channel, NotificationSettings, Topic } from '../../api/contract/account';
import type { Text } from '../../api/contract/catalog';
import { respond } from '../../api/mock/control';
import { StateView } from '../../app/StateView';
import { FormSkeleton, PageHeader, live, useAction, useCustomerId, useHoodOn } from '../../features/account/shared';
import { placesText } from '../../features/account/text/places';
import type { PlacesText } from '../../features/account/text/places';
import { useText } from '../../i18n';
import { useAsync } from '../../lib/useAsync';
import { emit } from '../../state/hood';

type RowId = Topic | 'loyalty';

interface Extras {
  paused: boolean;
  loyalty: Record<Channel, boolean>;
}

const defaultExtras: Extras = { paused: false, loyalty: { email: true, sms: false, push: false } };

const useExtras = create<{ byCustomer: Record<string, Extras>; put: (id: string, extras: Extras) => void }>((set) => ({
  byCustomer: {},
  put: (id, extras) => set((s) => ({ byCustomer: { ...s.byCustomer, [id]: extras } })),
}));

const CHANNELS: Channel[] = ['email', 'sms', 'push'];

function rows(text: PlacesText): { id: RowId; title: string; body: string }[] {
  return [
    { id: 'orders', title: text.topicOrders, body: text.topicOrdersBody },
    { id: 'back_in_stock', title: text.topicStock, body: text.topicStockBody },
    { id: 'price_drops', title: text.topicPrice, body: text.topicPriceBody },
    { id: 'drops', title: text.topicDrops, body: text.topicDropsBody },
    { id: 'agent_approvals', title: text.topicAgent, body: text.topicAgentBody },
    { id: 'loyalty', title: text.topicLoyalty, body: text.topicLoyaltyBody },
  ];
}

function channelName(channel: Channel, text: PlacesText) {
  return channel === 'email' ? text.channelEmail : channel === 'sms' ? text.channelSms : text.channelPush;
}

const isLocked = (row: RowId, channel: Channel) => row === 'orders' && channel === 'email';

function report(name: string, plain: Text, payload: unknown) {
  emit({ name, plain, source: 'shop', destination: 'swarog', path: ['shop', 'swarog'], payload, proposed: true });
}

const both = (key: 'eventNotifications' | 'eventPause' | 'eventResume'): Text => ({ en: placesText.en[key], pl: placesText.pl[key] });

export function Notifications() {
  const id = useCustomerId();
  const hood = useHoodOn();
  const text = useText(placesText);
  const toast = useToast();
  const { run } = useAction();
  const state = useAsync(() => accountApi.notifications(id), [id]);
  const current = useAccount((s) => s.records[id]?.notifications);
  const view = live(state, current);
  const extras = useExtras((s) => s.byCustomer[id]) ?? defaultExtras;
  const put = useExtras((s) => s.put);
  const [draft, setDraft] = useState<NotificationSettings>();
  const pending = useRef(0);

  const saveSettings = (next: NotificationSettings, prev: NotificationSettings, body: string, undoBody: string) => {
    setDraft(next);
    pending.current += 1;
    void run('save', () => accountApi.saveNotifications(id, next), () => {
      report('account.notifications_updated', both('eventNotifications'), { customer_id: id, settings: next });
      toast({ tone: 'success', title: text.settingSaved, body, actionLabel: text.undo, onAction: () => saveSettings(prev, next, undoBody, body) });
    }).finally(() => {
      pending.current -= 1;
      if (pending.current === 0) setDraft(undefined);
    });
  };

  const saveExtras = async (next: Extras, prev: Extras, onDone: () => void) => {
    put(id, next);
    const ok = await run('extras', () => respond(() => true, true));
    if (ok) onDone();
    else put(id, prev);
  };

  const toggle = (settings: NotificationSettings, row: RowId, channel: Channel, on: boolean) => {
    const topic = rows(text).find((r) => r.id === row)?.title ?? row;
    const name = channelName(channel, text);
    const body = on ? text.settingOn(name, topic) : text.settingOff(name, topic);
    const undoBody = on ? text.settingOff(name, topic) : text.settingOn(name, topic);
    if (row === 'loyalty') {
      const prev = extras;
      const next = { ...extras, loyalty: { ...extras.loyalty, [channel]: on } };
      const apply = (to: Extras, from: Extras, msg: string, undoMsg: string) =>
        void saveExtras(to, from, () => {
          report('account.notifications_updated', both('eventNotifications'), { customer_id: id, topic: 'loyalty', channels: to.loyalty });
          toast({ tone: 'success', title: text.settingSaved, body: msg, actionLabel: text.undo, onAction: () => apply(from, to, undoMsg, msg) });
        });
      apply(next, prev, body, undoBody);
      return;
    }
    saveSettings({ ...settings, [row]: { ...settings[row], [channel]: on } }, settings, body, undoBody);
  };

  const setPaused = (paused: boolean) => {
    const apply = (to: Extras, from: Extras) =>
      void saveExtras(to, from, () => {
        report(to.paused ? 'account.notifications_paused' : 'account.notifications_resumed', both(to.paused ? 'eventPause' : 'eventResume'), {
          customer_id: id,
          paused: to.paused,
          kept: ['orders.email'],
        });
        toast({
          tone: to.paused ? 'warning' : 'success',
          title: to.paused ? text.paused : text.resumed,
          body: to.paused ? text.pausedToast : text.resumedToast,
          actionLabel: text.undo,
          onAction: () => apply(from, to),
        });
      });
    apply({ ...extras, paused }, extras);
  };

  return (
    <div className="flex flex-col gap-8">
      <PageHeader title={text.notificationsTitle} lead={text.notificationsLead} />
      <StateView state={view} reload={state.reload} skeleton={<FormSkeleton fields={6} label={text.notificationsLoading} />}>
        {(loaded) => {
          const settings = draft ?? loaded;
          return (
            <div className="flex flex-col gap-6">
              <Panel title={text.pauseTitle}>
                <SettingsRow title={text.pauseSwitch} description={text.pauseBody}>
                  <Switch label={<span className="sr-only">{text.pauseSwitch}</span>} checked={extras.paused} onChange={(event) => setPaused(event.target.checked)} />
                </SettingsRow>
              </Panel>
              {extras.paused ? (
                <Banner
                  tone="warning"
                  title={text.pausedBanner}
                  action={
                    <Button variant="secondary" onClick={() => setPaused(false)}>
                      {text.resume}
                    </Button>
                  }
                >
                  {text.pausedBannerBody}
                </Banner>
              ) : null}
              <HoodMarker on={hood} label={text.hoodNotifications}>
                <Panel title={text.matrixLabel}>
                  <div role="group" aria-label={text.matrixLabel} className="flex flex-col">
                    {rows(text).map((row) => {
                      const values = row.id === 'loyalty' ? extras.loyalty : settings[row.id];
                      return (
                        <SettingsRow key={row.id} title={row.title} description={row.body}>
                          <div role="group" aria-label={row.title} className="grid w-full grid-cols-3 gap-4 md:w-auto md:gap-6">
                            {CHANNELS.map((channel) => {
                              const locked = isLocked(row.id, channel);
                              const name = channelName(channel, text);
                              return (
                                <Switch
                                  key={channel}
                                  className="min-h-11 gap-3"
                                  label={
                                    <>
                                      <span>{name}</span>
                                      <span className="sr-only">, {row.title}</span>
                                    </>
                                  }
                                  hint={locked ? text.lockedHint : undefined}
                                  aria-label={text.switchLabel(name, row.title)}
                                  checked={locked ? true : values[channel]}
                                  disabled={locked || extras.paused}
                                  onChange={(event) => toggle(settings, row.id, channel, event.target.checked)}
                                />
                              );
                            })}
                          </div>
                        </SettingsRow>
                      );
                    })}
                  </div>
                  <p className="flex items-start gap-3 rounded-skin bg-raised p-4 type-small text-muted">
                    <Lock aria-hidden="true" className="mt-0.5 size-4 shrink-0 text-accent" />
                    <span>{text.lockedNote}</span>
                  </p>
                </Panel>
              </HoodMarker>
            </div>
          );
        }}
      </StateView>
    </div>
  );
}
