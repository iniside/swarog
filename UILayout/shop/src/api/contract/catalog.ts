export type Lang = 'en' | 'pl';
export type Text = Record<Lang, string>;

export type CategoryId = 'knives' | 'pans' | 'fire' | 'home';
export type Shape = 'knife' | 'pan' | 'axe' | 'tool' | 'hook' | 'candle' | 'bottle';
export type Source = 'own' | 'partner';

export interface Category {
  id: CategoryId;
  name: Text;
  blurb: Text;
  shape: Shape;
}

export interface AxisOption {
  value: string;
  label: Text;
  price_delta: number;
}

export interface Axis {
  id: 'size' | 'wood' | 'finish';
  label: Text;
  options: AxisOption[];
}

export interface Variant {
  product_id: string;
  options: Record<string, string>;
  price: number;
  /** The lowest price of the 30 days before the reduction to `price`. */
  lowest_price?: number;
  stock: number;
}

export interface Spec {
  label: Text;
  value: Text;
}

export interface Review {
  id: string;
  author: string;
  rating: number;
  text: Text;
  verified: boolean;
  with_photo: boolean;
  date?: number;
  themes?: ReviewTheme[];
  photos?: number;
  helpful?: number;
  reply?: Text;
}

export type ReviewTheme = 'edge' | 'patina' | 'weight' | 'delivery' | 'engraving' | 'care' | 'value' | 'finish';

export interface Question {
  id: string;
  family_id: string;
  author: string;
  text: Text;
  asked_at: number;
  pending?: boolean;
  answer?: { by: 'forge' | 'buyer'; author: string; text: Text; at: number };
}

export interface Recommendation {
  family_id: string;
  kind: 'goes_with' | 'also_bought' | 'similar';
  reason: Text;
}

export interface Bundle {
  id: string;
  name: Text;
  blurb: Text;
  product_ids: string[];
  discount_percent: number;
}

export interface Family {
  id: string;
  category: CategoryId;
  shape: Shape;
  source: Source;
  kind: 'product' | 'service';
  name: Text;
  tagline: Text;
  description: Text;
  currency: 'PLN';
  vat_rate: number;
  axes: Axis[];
  variants: Variant[];
  specs: Spec[];
  care: Text;
  rating: number;
  review_count: number;
  reviews: Review[];
  badge?: Text;
  engravable: boolean;
  tags: string[];
  model?: string;
  rating_breakdown?: [number, number, number, number, number];
}

export interface CatalogQuery {
  category?: CategoryId;
  text?: string;
  max_price?: number;
  in_stock?: boolean;
  wood?: string;
  sort?: 'featured' | 'price_asc' | 'price_desc' | 'rating';
}

export interface CatalogApi {
  categories(): Promise<Category[]>;
  families(query?: CatalogQuery): Promise<Family[]>;
  family(id: string): Promise<Family>;
  variant(product_id: string): Promise<{ family: Family; variant: Variant }>;
  questions(family_id: string): Promise<Question[]>;
  ask(family_id: string, text: string, author: string): Promise<Question>;
  recommendations(family_id: string): Promise<Recommendation[]>;
  bundles(family_id?: string): Promise<Bundle[]>;
}
