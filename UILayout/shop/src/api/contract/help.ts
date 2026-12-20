import type { Text } from './catalog';

export type FaqGroupId = 'orders' | 'payment' | 'returns' | 'care' | 'business' | 'demo';

export interface FaqItem {
  id: string;
  question: Text;
  answer: Text;
}

export interface FaqGroup {
  id: FaqGroupId;
  title: Text;
  items: FaqItem[];
}

export interface OpeningHours {
  days: Text;
  hours: Text;
}

export interface ContactInfo {
  name: string;
  street: string;
  city: string;
  country: Text;
  phone: string;
  phoneDisplay: string;
  email: string;
  hours: OpeningHours[];
  note: Text;
  pin: { x: number; y: number };
}

export type ContactTopic = 'order' | 'product' | 'sharpening' | 'business' | 'other';

export interface ContactMessage {
  name: string;
  email: string;
  topic: ContactTopic;
  orderNumber?: string;
  message: string;
}

export interface ContactReceipt {
  reference: string;
  receivedAt: number;
}

export interface HelpApi {
  faq(): Promise<FaqGroup[]>;
  contact(): Promise<ContactInfo>;
  send(message: ContactMessage): Promise<ContactReceipt>;
}

export const MESSAGE_MAX = 1200;
export const MESSAGE_MIN = 20;
