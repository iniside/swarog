import { useState } from 'react';
import { AccountNav, GiftCardFace, Panel, PointsMeter, RuleList, SettingsRow, StatTile, TierLadder } from '@kovan/ds/components/Account';
import type { AccountNavItem, TierState, TierStep } from '@kovan/ds/components/Account';
import { Button } from '@kovan/ds/components/Button';
import { Switch } from '@kovan/ds/components/Choice';
import { StatusPill } from '@kovan/ds/components/Feedback';
import { Icon } from '@kovan/ds/icons';
import { useT, useText } from '../../../i18n';
import { LibSection, Specimen, StateRow } from '../kit';
import { flowText } from '../text/flow';

function Nav() {
  const t = useText(flowText).account.nav;
  const [current, setCurrent] = useState('overview');
  const items: AccountNavItem[] = [
    { id: 'overview', label: t.overview, icon: <Icon name="home" size="sm" />, group: 'shop' },
    { id: 'orders', label: t.orders, icon: <Icon name="truck" size="sm" />, group: 'shop' },
    { id: 'giftCards', label: t.giftCards, icon: <Icon name="card" size="sm" />, group: 'shop' },
    { id: 'loyalty', label: t.loyalty, icon: <Icon name="flame" size="sm" />, group: 'you' },
    { id: 'addresses', label: t.addresses, icon: <Icon name="home" size="sm" />, group: 'you' },
    { id: 'notifications', label: t.notifications, icon: <Icon name="info" size="sm" />, group: 'you' },
  ].map((item) => ({ ...item, current: item.id === current }));
  return (
    <Specimen name="AccountNav">
      <div className="max-w-xs">
        <AccountNav
          label={t.label}
          items={items}
          renderLink={(item, className, children) => (
            <button type="button" className={className} aria-current={item.current ? 'page' : undefined} onClick={() => setCurrent(item.id)}>
              {children}
            </button>
          )}
          footer={<Button variant="ghost" size="sm">{t.signOut}</Button>}
        />
      </div>
    </Specimen>
  );
}

function Panels() {
  const t = useText(flowText).account;
  const { money } = useT();
  const [news, setNews] = useState(true);
  const [sms, setSms] = useState(false);
  return (
    <>
      <Specimen name="Panel">
        <div className="grid gap-4 md:grid-cols-2">
          <StateRow label={t.panel.level2} stack>
            <Panel title={t.panel.title} action={<Button variant="ghost" size="sm">{t.panel.action}</Button>}>
              <p className="type-body text-muted">{t.panel.body}</p>
            </Panel>
          </StateRow>
          <StateRow label={t.panel.level3} stack>
            <Panel title={t.panel.title} level={3}>
              <p className="type-body text-muted">{t.panel.body}</p>
            </Panel>
          </StateRow>
        </div>
      </Specimen>
      <Specimen name="StatTile">
        <div className="grid gap-4 sm:grid-cols-2 xl:grid-cols-4">
          <StateRow label={t.stat.neutral} stack>
            <StatTile label={t.stat.orders} value="14" detail={t.stat.ordersDetail} />
          </StateRow>
          <StateRow label={t.stat.accent} stack>
            <StatTile label={t.stat.points} value="840" detail={t.stat.pointsDetail} tone="accent" />
          </StateRow>
          <StateRow label={t.stat.success} stack>
            <StatTile label={t.stat.saved} value={money(18600)} detail={t.stat.savedDetail} tone="success" />
          </StateRow>
          <StateRow label={t.stat.warning} stack>
            <StatTile label={t.stat.alert} value="3" detail={t.stat.alertDetail} tone="warning" footer={<StatusPill tone="warning" label={t.stat.alertDetail} />} />
          </StateRow>
        </div>
      </Specimen>
      <Specimen name="SettingsRow">
        <div>
          <SettingsRow title={t.settings.news} description={t.settings.newsHint}>
            <Switch label={news ? t.settings.on : t.settings.off} checked={news} onChange={(e) => setNews(e.currentTarget.checked)} />
          </SettingsRow>
          <SettingsRow title={t.settings.sms} description={t.settings.smsHint}>
            <Switch label={sms ? t.settings.on : t.settings.off} checked={sms} onChange={(e) => setSms(e.currentTarget.checked)} />
          </SettingsRow>
          <SettingsRow title={t.settings.lang}>
            <Button variant="secondary" size="sm">{t.settings.edit}</Button>
          </SettingsRow>
        </div>
      </Specimen>
    </>
  );
}

function Rules() {
  const t = useText(flowText).account.rules;
  const set = (met: boolean[]) => t.items.map((label, index) => ({ label, met: met[index] ?? false }));
  return (
    <Specimen name="RuleList">
      <div className="grid gap-6 md:grid-cols-3">
        <StateRow label={t.allMet} stack><RuleList label={t.label} rules={set([true, true, true])} metLabel={t.met} missingLabel={t.missing} /></StateRow>
        <StateRow label={t.someMet} stack><RuleList label={t.label} rules={set([true, false, true])} metLabel={t.met} missingLabel={t.missing} /></StateRow>
        <StateRow label={t.noneMet} stack><RuleList label={t.label} rules={set([false, false, false])} metLabel={t.met} missingLabel={t.missing} /></StateRow>
      </div>
    </Specimen>
  );
}

function Loyalty() {
  const t = useText(flowText).account;
  const p = t.points;
  const tiers = (currentIndex: number): TierStep[] =>
    (['spark', 'ember', 'forge'] as const).map((id, index) => {
      const state: TierState = index < currentIndex ? 'reached' : index === currentIndex ? 'current' : index === currentIndex + 1 ? 'next' : 'locked';
      return {
        id,
        name: t.tiers[id],
        threshold: { spark: t.tiers.sparkAt, ember: t.tiers.emberAt, forge: t.tiers.forgeAt }[id],
        perks: { spark: t.tiers.sparkPerks, ember: t.tiers.emberPerks, forge: t.tiers.forgePerks }[id],
        state,
        badge: state === 'current' ? t.tiers.you : undefined,
      };
    });
  return (
    <>
      <Specimen name="PointsMeter">
        <div className="grid gap-6 md:grid-cols-3">
          <StateRow label={p.start} stack>
            <PointsMeter balance="40" balanceLabel={p.balanceLabel} progress={0.1} progressLabel={p.progressLabel} from={t.tiers.spark} to={t.tiers.emberAt} />
          </StateRow>
          <StateRow label={p.mid} stack>
            <PointsMeter balance="700" balanceLabel={p.balanceLabel} progress={0.5} progressLabel={p.progressLabel} from={p.from} to={p.to} />
          </StateRow>
          <StateRow label={p.near} stack>
            <PointsMeter balance={p.balance} balanceLabel={p.balanceLabel} progress={0.84} progressLabel={p.progressLabel} from={p.from} to={p.to} caption={p.caption} />
          </StateRow>
        </div>
      </Specimen>
      <Specimen name="TierLadder">
        {[0, 1, 2].map((index) => {
          const name = t.tiers[(['spark', 'ember', 'forge'] as const)[index] ?? 'spark'];
          return (
            <StateRow key={index} label={t.tiers.current(name)} stack>
              <TierLadder label={t.tiers.label} tiers={tiers(index)} />
            </StateRow>
          );
        })}
      </Specimen>
    </>
  );
}

function GiftCards() {
  const t = useText(flowText).account.gift;
  const { money } = useT();
  return (
    <Specimen name="GiftCardFace">
      <div className="grid gap-6 md:grid-cols-3">
        <StateRow label={t.active} stack>
          <GiftCardFace amount={money(30000)} code="KOVN-7Q4M-2XTA" status={<StatusPill tone="success" label={t.active} />} caption={t.activeCaption} />
        </StateRow>
        <StateRow label={t.scheduled} stack>
          <GiftCardFace amount={money(50000)} code="KOVN-H8RW-5LBE" status={<StatusPill tone="info" label={t.scheduled} />} caption={t.scheduledCaption} />
        </StateRow>
        <StateRow label={t.spent} stack>
          <GiftCardFace amount={money(0)} code="KOVN-3DZC-9PFU" status={<StatusPill tone="neutral" label={t.spent} />} caption={t.spentCaption} dimmed />
        </StateRow>
      </div>
    </Specimen>
  );
}

export function AccountSpecimens() {
  const t = useText(flowText).account;
  return (
    <LibSection id="account" title={t.title} lead={t.lead}>
      <Nav />
      <Panels />
      <Rules />
      <Loyalty />
      <GiftCards />
    </LibSection>
  );
}
