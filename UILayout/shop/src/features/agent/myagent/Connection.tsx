import { useState } from 'react';
import { Panel } from '@kovan/ds/components/Account';
import { SecretField } from '@kovan/ds/components/AgentAccount';
import { Button } from '@kovan/ds/components/Button';
import { Banner, StatusPill } from '@kovan/ds/components/Feedback';
import { Modal, useToast } from '@kovan/ds/components/Overlay';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { Icon } from '@kovan/ds/icons';
import { myAgent } from '../../../api/agent';
import type { AgentAccount } from '../../../api/contract/agent';
import { useT, useText } from '../../../i18n';
import { myAgentText } from '../../../i18n/myAgent';
import { useSettings } from '../../../state/settings';
import { copyText, report, useAgo, useFailToast } from './shared';

export function Connection({ account, token, onRevoked }: { account: AgentAccount; token?: string; onRevoked: () => void }) {
  const x = useText(myAgentText).connection;
  const { date } = useT();
  const ago = useAgo();
  const toast = useToast();
  const fail = useFailToast();
  const hood = useSettings((s) => s.hood);
  const [copyState, setCopyState] = useState<'idle' | 'copied' | 'failed'>('idle');
  const [busy, setBusy] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const paused = account.status === 'paused';

  const copy = async () => {
    if (!token) return;
    setCopyState((await copyText(token)) ? 'copied' : 'failed');
  };

  const toggle = async () => {
    setBusy(true);
    try {
      const next = await myAgent.setStatus(paused ? 'active' : 'paused');
      report(
        next.status === 'paused' ? 'accounts.agent_disabled' : 'accounts.agent_enabled',
        next.status === 'paused' ? { en: 'Swarog disabled the agent; its calls are refused', pl: 'Swarog wyłączył agenta; jego wywołania są odrzucane' } : { en: 'Swarog enabled the agent again', pl: 'Swarog ponownie włączył agenta' },
        { agent_id: next.id, status: next.status },
        false,
      );
      toast({ title: next.status === 'paused' ? x.pausedToast : x.resumedToast, tone: next.status === 'paused' ? 'warning' : 'success' });
    } catch {
      fail();
    } finally {
      setBusy(false);
    }
  };

  const revoke = async () => {
    setBusy(true);
    try {
      await myAgent.revoke();
      report('accounts.agent_deleted', { en: 'Swarog deleted the agent account and revoked its tokens', pl: 'Swarog usunął konto agenta i unieważnił jego tokeny' }, { agent_id: account.id, revoked: 'all tokens' }, false);
      setConfirm(false);
      toast({ title: x.revoked, body: x.revokedBody, tone: 'success' });
      onRevoked();
    } catch {
      fail();
    } finally {
      setBusy(false);
    }
  };

  return (
    <Panel
      title={x.title}
      action={
        <HoodMarker on={hood} label="swarog.accounts.agents">
          <StatusPill tone={paused ? 'warning' : 'success'} label={paused ? x.paused : x.active} live={!paused} />
        </HoodMarker>
      }
    >
      <div className="flex flex-col gap-1">
        <p className="type-heading">{account.name}</p>
        <p className="type-small text-muted">
          {x.lastCall(ago(account.last_call_at))} · {x.since(date(account.created_at))}
        </p>
      </div>
      {paused ? (
        <Banner tone="warning" title={x.pausedBanner}>
          {x.pausedBody}
        </Banner>
      ) : null}
      <SecretField
        label={x.tokenLabel}
        value={token ?? account.key_prefix}
        masked={!token}
        copyLabel={x.copy}
        copiedLabel={x.copied}
        failedLabel={x.copyFailed}
        copyState={copyState}
        onCopy={token ? copy : undefined}
        note={
          <>
            <p>{token ? x.tokenOnce : x.tokenMasked}</p>
            <p className="font-semibold">{x.demoNote}</p>
          </>
        }
      />
      <div className="flex flex-wrap gap-3">
        <Button variant="secondary" loading={busy && !confirm} onClick={toggle} iconStart={<Icon name={paused ? 'play' : 'pause'} size="sm" />}>
          {paused ? x.resume : x.pause}
        </Button>
        <Button variant="ghost" onClick={() => setConfirm(true)} iconStart={<Icon name="lock" size="sm" />}>
          {x.revoke}
        </Button>
      </div>
      <Modal
        open={confirm}
        onClose={() => setConfirm(false)}
        title={x.revokeTitle}
        closeLabel={x.close}
        footer={
          <div className="flex flex-wrap justify-end gap-3">
            <Button variant="secondary" onClick={() => setConfirm(false)}>
              {x.cancel}
            </Button>
            <Button variant="danger" loading={busy} onClick={revoke}>
              {x.revokeConfirm}
            </Button>
          </div>
        }
      >
        <p className="text-muted">{x.revokeBody(account.name)}</p>
      </Modal>
    </Panel>
  );
}
