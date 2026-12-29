import { mockControl } from '../../api/mock/control';
import { useLists } from '../../state/lists';
import type { DemoState } from '../types';

const group = { en: 'Product', pl: 'Produkt' };

export const productStates: DemoState[] = [
  { id: 'product-normal', group, label: { en: 'Product page', pl: 'Strona produktu' }, path: '/product/chef-210' },
  { id: 'product-low-stock', group, label: { en: 'Low stock (3 left)', pl: 'Mało sztuk (zostały 3)' }, path: '/product/chef-210?variant=chef-210-ash-forge' },
  { id: 'product-sold-out', group, label: { en: 'Sold out, with stock alert', pl: 'Wyprzedane, z powiadomieniem' }, path: '/product/santoku-165?variant=santoku-165-walnut' },
  { id: 'product-sale', group, label: { en: 'On sale', pl: 'W promocji' }, path: '/product/bread-240' },
  { id: 'product-subscription', group, label: { en: 'Offered as a subscription', pl: 'Także w subskrypcji' }, path: '/product/care-oil' },
  { id: 'product-partner', group, label: { en: 'Partner smithy product', pl: 'Produkt kuźni partnerskiej' }, path: '/product/fire-tongs' },
  { id: 'product-service', group, label: { en: 'Service (sharpening)', pl: 'Usługa (ostrzenie)' }, path: '/product/sharpening' },
  { id: 'product-3d', group, label: { en: '3D view open', pl: 'Otwarty widok 3D' }, path: '/product/chef-210?view=3d' },
  { id: 'product-configure', group, label: { en: 'Configurator', pl: 'Konfigurator' }, path: '/product/chef-210/configure' },
  { id: 'product-configure-engraving', group, label: { en: 'Configurator with engraving', pl: 'Konfigurator z grawerem' }, path: '/product/chef-210/configure?engrave=KOVAN' },
  { id: 'product-configure-nothing', group, label: { en: 'Nothing to configure', pl: 'Nic do skonfigurowania' }, path: '/product/pan-crepe/configure' },
  {
    id: 'product-compare-three',
    group,
    label: { en: 'Compare three products', pl: 'Porównanie trzech produktów' },
    path: '/compare',
    setup: () => useLists.setState({ compare: ['chef-210', 'santoku-165', 'cleaver-180'] }),
  },
  { id: 'product-compare-empty', group, label: { en: 'Compare, empty', pl: 'Porównanie, puste' }, path: '/compare', setup: () => useLists.setState({ compare: [] }) },
  {
    id: 'product-loading',
    group,
    label: { en: 'Product loading', pl: 'Produkt się wczytuje' },
    path: '/product/chef-210',
    setup: () => {
      mockControl.fault = 'slow';
    },
  },
  {
    id: 'product-down',
    group,
    label: { en: 'Product, backend down', pl: 'Produkt, backend nie odpowiada' },
    path: '/product/chef-210',
    setup: () => {
      mockControl.fault = 'unavailable';
    },
  },
  { id: 'product-not-found', group, label: { en: 'Product not found', pl: 'Nie ma takiego produktu' }, path: '/product/unknown' },
];
