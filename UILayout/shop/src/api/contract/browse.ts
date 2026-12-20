import type { CategoryId, Family, Text } from './catalog';

export type DropStatus = 'upcoming' | 'open' | 'sold_out' | 'closed';

export interface Drop {
  id: string;
  family_id: string;
  title: Text;
  lead: Text;
  batch: number;
  left: number;
  opens_at: number;
  closes_at: number;
  next_batch: Text;
  status: DropStatus;
}

export interface Purchase {
  id: string;
  name: string;
  from: Text;
  female: boolean;
  family_id: string;
  minutes_ago: number;
}

export interface Quote {
  id: string;
  author: string;
  city: string;
  rating: number;
  text: Text;
  family_id: string;
}

export interface SocialProof {
  forged_this_month: number;
  purchases: Purchase[];
  quotes: Quote[];
}

export type RowKind = 'looked' | 'cart' | 'restocked' | 'popular';

export interface PersonalRow {
  id: string;
  kind: RowKind;
  reason: Text;
  families: Family[];
}

export interface RowInput {
  recent: string[];
  cart_family_ids: string[];
}

export interface Bundle {
  id: string;
  title: Text;
  body: Text;
  add_product_id: string;
  percent: number;
}

export interface Facet {
  category: CategoryId;
  count: number;
}

export interface SearchResult {
  query: string;
  terms: string[];
  families: Family[];
  facets: Facet[];
  suggestion?: string;
}

export interface StockCheck {
  product_id: string;
  stock: number;
  checked_at: number;
}

export interface BrowseApi {
  drop(): Promise<Drop>;
  proof(): Promise<SocialProof>;
  rows(input: RowInput): Promise<PersonalRow[]>;
  bundles(product_ids: string[]): Promise<Bundle[]>;
  search(query: string, category?: CategoryId): Promise<SearchResult>;
  recheck(product_ids: string[]): Promise<StockCheck[]>;
}
