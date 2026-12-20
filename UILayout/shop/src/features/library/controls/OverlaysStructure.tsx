import { useRef, useState } from 'react';
import { Link } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { Switch } from '@kovan/ds/components/Choice';
import { Badge } from '@kovan/ds/components/Feedback';
import { Drawer, Modal, Popover, Tooltip, useScrollLock } from '@kovan/ds/components/Overlay';
import { Accordion, Breadcrumbs, DataTable, Pagination, Tabs, Timeline } from '@kovan/ds/components/Structure';
import type { Column, TimelineStep } from '@kovan/ds/components/Structure';
import { Icon } from '@kovan/ds/icons';
import { useT, useText } from '../../../i18n';
import { LibSection, Specimen, StateRow } from '../kit';
import { controlsText } from '../text/controls';

type Side = 'left' | 'right' | 'bottom';
const SIDES: Side[] = ['left', 'right', 'bottom'];

function PopoverSample({ align, label }: { align: 'start' | 'end'; label: string }) {
  const o = useText(controlsText).o;
  const [open, setOpen] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  return (
    <div className="grid gap-2">
      <p className="type-caption text-muted">{label}</p>
      <div className="relative w-fit">
        <button
          ref={trigger}
          type="button"
          aria-expanded={open}
          onClick={() => setOpen(!open)}
          className="type-small focus-ring inline-flex min-h-11 items-center gap-2 rounded-skin border-skin border-line px-3 text-text hover:border-text"
        >
          <Icon name="info" size="sm" aria-hidden="true" />
          {o.popoverOpen}
        </button>
        <Popover open={open} onClose={() => setOpen(false)} align={align} label={o.popoverTitle} ignore={trigger} className="w-72">
          <p className="type-title text-text">{o.popoverTitle}</p>
          <p className="type-small mt-2 text-muted">{o.popoverBody}</p>
        </Popover>
      </div>
    </div>
  );
}

export function OverlaysSection() {
  const x = useText(controlsText);
  const o = x.o;
  const [modal, setModal] = useState(false);
  const [drawer, setDrawer] = useState<Side | null>(null);
  const [locked, setLocked] = useState(false);
  useScrollLock(locked);

  return (
    <LibSection id="overlays" title={o.title} lead={o.lead}>
      <Specimen name="Modal" note={o.modalNote}>
        <StateRow label={x.common.open}>
          <Button variant="danger" onClick={() => setModal(true)}>
            {o.openModal}
          </Button>
        </StateRow>
        <Modal
          open={modal}
          onClose={() => setModal(false)}
          title={o.modalTitle}
          closeLabel={x.common.close}
          footer={
            <div className="flex flex-wrap justify-end gap-3">
              <Button variant="secondary" onClick={() => setModal(false)}>
                {x.common.keep}
              </Button>
              <Button variant="danger" onClick={() => setModal(false)}>
                {o.remove}
              </Button>
            </div>
          }
        >
          <p className="type-body text-muted">{o.modalBody}</p>
        </Modal>
      </Specimen>
      <Specimen name="Drawer" note={o.drawerNote}>
        <StateRow label={x.common.open}>
          {SIDES.map((side) => (
            <Button key={side} variant="secondary" onClick={() => setDrawer(side)}>
              {o.side[side]}
            </Button>
          ))}
        </StateRow>
        {SIDES.map((side) => (
          <Drawer
            key={side}
            side={side}
            open={drawer === side}
            onClose={() => setDrawer(null)}
            title={o.drawerTitle[side]}
            closeLabel={x.common.close}
            footer={
              <Button block onClick={() => setDrawer(null)}>
                {o.done}
              </Button>
            }
          >
            <p className="type-body text-muted">{o.drawerBody[side]}</p>
          </Drawer>
        ))}
      </Specimen>
      <Specimen name="Popover" note={o.popoverNote}>
        <div className="flex flex-wrap justify-between gap-6 pb-40">
          <PopoverSample align="start" label={o.alignStart} />
          <PopoverSample align="end" label={o.alignEnd} />
        </div>
      </Specimen>
      <Specimen name="Tooltip" note={o.tooltipNote}>
        <StateRow label={`${o.top} / ${o.bottom}`}>
          <Tooltip text={o.tipWishlist}>
            <button type="button" aria-label={o.tipWishlist} className="focus-ring flex size-11 items-center justify-center rounded-skin border-skin border-line text-text hover:border-text">
              <Icon name="heart" size="sm" aria-hidden="true" />
            </button>
          </Tooltip>
          <Tooltip text={o.tipCompare} placement="bottom">
            <button type="button" aria-label={o.tipCompare} className="focus-ring flex size-11 items-center justify-center rounded-skin border-skin border-line text-text hover:border-text">
              <Icon name="compare" size="sm" aria-hidden="true" />
            </button>
          </Tooltip>
        </StateRow>
      </Specimen>
      <Specimen name="useScrollLock" note={o.scrollLockNote}>
        <Switch label={o.scrollLockLabel} checked={locked} onChange={(event) => setLocked(event.currentTarget.checked)} />
      </Specimen>
    </LibSection>
  );
}

interface Row {
  id: string;
  name: string;
  category: string;
  stock: number;
  price: number;
}

export function StructureSection() {
  const x = useText(controlsText);
  const s = x.s;
  const { money } = useT();
  const [page, setPage] = useState(3);

  const rows: Row[] = [
    { id: 'chef-210', name: s.rows.chef, category: s.cats.knives, stock: 3, price: 34900 },
    { id: 'pan-carbon', name: s.rows.pan, category: s.cats.pans, stock: 12, price: 28900 },
    { id: 'axe-splitting', name: s.rows.axe, category: s.cats.outdoor, stock: 0, price: 41900 },
    { id: 'hook-rail', name: s.rows.hook, category: s.cats.home, stock: 7, price: 13900 },
  ];
  const columns: Column<Row>[] = [
    { key: 'name', header: s.col.name, cell: (r) => <Link to={`/product/${r.id}`} className="focus-ring rounded-sm text-text underline-offset-4 hover:underline">{r.name}</Link>, sort: (a, b) => a.name.localeCompare(b.name) },
    { key: 'category', header: s.col.category, cell: (r) => r.category, sort: (a, b) => a.category.localeCompare(b.category) },
    {
      key: 'stock',
      header: s.col.stock,
      cell: (r) => <Badge tone={r.stock === 0 ? 'danger' : r.stock < 5 ? 'warning' : 'success'}>{s.left(r.stock)}</Badge>,
      sort: (a, b) => a.stock - b.stock,
    },
    { key: 'price', header: s.col.price, align: 'right', cell: (r) => money(r.price), sort: (a, b) => a.price - b.price },
  ];
  const steps: TimelineStep[] = [
    { id: 'placed', state: 'done', label: s.steps.placed.label, detail: s.steps.placed.detail, at: '09:12' },
    { id: 'paid', state: 'done', label: s.steps.paid.label, detail: s.steps.paid.detail, at: '09:14' },
    { id: 'problem', state: 'problem', label: s.steps.problem.label, detail: s.steps.problem.detail, at: '11:40' },
    { id: 'forging', state: 'current', label: s.steps.forging.label, detail: s.steps.forging.detail },
    { id: 'shipped', state: 'coming', label: s.steps.shipped.label, detail: s.steps.shipped.detail },
  ];
  const crumbLink = (to: string, label: string) => (
    <Link to={to} className="focus-ring rounded-sm hover:text-text">
      {label}
    </Link>
  );

  return (
    <LibSection id="structure" title={s.title} lead={s.lead}>
      <Specimen name="Tabs" note={s.tabsNote}>
        <Tabs
          label={s.tabsLabel}
          items={(['details', 'care', 'delivery'] as const).map((id) => ({
            id: `lib-tab-${id}`,
            label: s.tabItems[id].label,
            content: <p className="type-body text-text">{s.tabItems[id].body}</p>,
          }))}
        />
      </Specimen>
      <Specimen name="Accordion">
        <Accordion
          items={(['rust', 'sharpen', 'return'] as const).map((id) => ({
            id: `lib-acc-${id}`,
            title: s.accordionItems[id].title,
            content: <p className="type-body text-muted">{s.accordionItems[id].body}</p>,
          }))}
        />
      </Specimen>
      <Specimen name="Breadcrumbs">
        <Breadcrumbs
          label={s.breadcrumbsLabel}
          items={[
            { label: s.crumbs.home, node: crumbLink('/', s.crumbs.home) },
            { label: s.crumbs.knives, node: crumbLink('/products?category=knives', s.crumbs.knives) },
            { label: s.crumbs.chef },
          ]}
        />
      </Specimen>
      <Specimen name="Pagination">
        <StateRow label={s.interactive}>
          <Pagination page={page} pages={8} onChange={setPage} label={s.paginationLabel} previousLabel={s.previous} nextLabel={s.next} />
        </StateRow>
        <StateRow label={s.single}>
          <Pagination page={1} pages={1} onChange={() => undefined} label={s.paginationLabel} previousLabel={s.previous} nextLabel={s.next} />
        </StateRow>
      </Specimen>
      <Specimen name="DataTable" note={s.tableNote}>
        <StateRow label={s.withRows} stack>
          <DataTable columns={columns} rows={rows} rowKey={(r) => r.id} caption={s.caption} />
        </StateRow>
        <StateRow label={s.empty} stack>
          <DataTable columns={columns} rows={[]} rowKey={(r) => r.id} caption={s.emptyCaption} />
          <p className="type-small text-muted">{s.emptyNote}</p>
        </StateRow>
      </Specimen>
      <Specimen name="Timeline" note={s.timelineNote}>
        <Timeline label={s.timelineLabel} steps={steps} />
      </Specimen>
    </LibSection>
  );
}
