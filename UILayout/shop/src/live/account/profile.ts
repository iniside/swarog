import { ApiError } from '../../api/error';
import { apiKey } from '../client';
import { session } from './session';

export interface Profile {
  email: string;
  firstName: string;
  lastName: string;
}

const text = (value: unknown) => (typeof value === 'string' ? value : '');

export async function loadProfile(): Promise<Profile> {
  const response = await session.authorized('/accounts/customer-profile', { headers: { 'X-Api-Key': await apiKey() } });
  if (!response.ok) throw new ApiError('Unavailable', `the profile answered ${response.status}`);
  const view = (await response.json()) as Record<string, unknown>;
  return { email: text(view.contact_email), firstName: text(view.first_name), lastName: text(view.last_name) };
}
